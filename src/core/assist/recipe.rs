//! Declarative JSON sprite recipe compiler.
//!
//! Compiles a structured multi-part [`SpriteRecipe`] into per-part [`PixelBuffer`]s,
//! an alpha-over composited buffer, optional autofix summary, and optional pixel-art lint report.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use crate::core::assist::color_ramp::{synthesize_ramp, RampSpec};
use crate::core::assist::constraints::EditConstraints;
use crate::core::assist::lint::{
    autofix_region, lint_region, AutoFixOptions, AutoFixSummary, LintOptions, LintReport,
};
use crate::core::assist::primitives::{
    apply_symmetry, bresenham_points, draw_cylindrical_wrap, draw_limb_chain,
    draw_pixel_perfect_curve, draw_tapered_capsule, eval_sdf_boolean, SdfNode, SdfOp, SdfPrimitive,
    SymmetrySourceSide,
};
use crate::core::assist::shading::{
    apply_25d_shading, apply_outline, DitherKind, MaterialKind, OutlineConnectivity,
    OutlineOptions, OutlinePlacement, ShadingOptions, ShadingProfile,
};
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;

fn default_ramp_steps() -> usize {
    5
}

fn default_light_dir() -> [f32; 3] {
    [-0.55, -0.55, 0.63]
}

fn default_true() -> bool {
    true
}

fn default_one() -> f32 {
    1.0
}

fn default_symmetry_side() -> String {
    "left_to_right".to_string()
}

fn default_profile() -> String {
    "dome".to_string()
}

fn default_sdf_op() -> String {
    "union".to_string()
}

/// Parse a CSS-style hex color string (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, with or without `#`).
pub fn parse_hex_color(s: &str) -> Result<Color, String> {
    let raw = s.trim().strip_prefix('#').unwrap_or_else(|| s.trim());
    let parse_byte = |hex: &str| -> Result<u8, String> {
        u8::from_str_radix(hex, 16).map_err(|_| format!("invalid hex color '{s}'"))
    };
    let expand_nibble = |hex: &str| -> Result<u8, String> {
        let n = u8::from_str_radix(hex, 16).map_err(|_| format!("invalid hex color '{s}'"))?;
        Ok((n << 4) | n)
    };

    match raw.len() {
        3 => Ok(Color::rgb(
            expand_nibble(&raw[0..1])?,
            expand_nibble(&raw[1..2])?,
            expand_nibble(&raw[2..3])?,
        )),
        4 => Ok(Color::rgba(
            expand_nibble(&raw[0..1])?,
            expand_nibble(&raw[1..2])?,
            expand_nibble(&raw[2..3])?,
            expand_nibble(&raw[3..4])?,
        )),
        6 => Ok(Color::rgb(
            parse_byte(&raw[0..2])?,
            parse_byte(&raw[2..4])?,
            parse_byte(&raw[4..6])?,
        )),
        8 => Ok(Color::rgba(
            parse_byte(&raw[0..2])?,
            parse_byte(&raw[2..4])?,
            parse_byte(&raw[4..6])?,
            parse_byte(&raw[6..8])?,
        )),
        _ => Err(format!(
            "invalid hex color '{s}': expected #RGB, #RGBA, #RRGGBB, or #RRGGBBAA"
        )),
    }
}

/// Palette definition in a [`SpriteRecipe`]: either an explicit dark-to-light hex list
/// or an OKLab hue-shifted ramp synthesized from a base color.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum PaletteDef {
    Colors(Vec<String>),
    Synthesized {
        base: String,
        #[serde(default = "default_ramp_steps")]
        steps: usize,
        #[serde(default)]
        l_min: Option<f32>,
        #[serde(default)]
        l_max: Option<f32>,
        #[serde(default)]
        shadow_cool_shift: Option<f32>,
        #[serde(default)]
        light_warm_shift: Option<f32>,
    },
}

/// Top-level declarative multi-part sprite recipe.
#[derive(Clone, Debug, Deserialize)]
pub struct SpriteRecipe {
    #[serde(default = "default_light_dir")]
    pub light_dir: [f32; 3],
    #[serde(default)]
    pub palettes: HashMap<String, PaletteDef>,
    pub parts: Vec<PartSpec>,
    #[serde(default = "default_true")]
    pub autofix: bool,
    #[serde(default = "default_true")]
    pub run_lint: bool,
}

/// Specification for a single sprite part / layer.
#[derive(Clone, Debug, Deserialize)]
pub struct PartSpec {
    pub name: String,
    #[serde(default)]
    pub layer: Option<String>,
    #[serde(default)]
    pub shapes: Vec<RecipeShape>,
    #[serde(default)]
    pub symmetry: Option<RecipeSymmetry>,
    #[serde(default)]
    pub shading: Option<RecipeShading>,
    #[serde(default)]
    pub casts_shadow_on: Vec<String>,
    #[serde(default)]
    pub outline: Option<RecipeOutline>,
    #[serde(default)]
    pub details: Vec<RecipeDetail>,
}

/// Optional vertical-axis symmetry mirroring for a part.
#[derive(Clone, Debug, Deserialize)]
pub struct RecipeSymmetry {
    pub axis_x: f32,
    #[serde(default = "default_symmetry_side")]
    pub side: String,
    #[serde(default = "default_one")]
    pub far_scale: f32,
}

/// Optional 2.5D directional shading configuration for a part.
#[derive(Clone, Debug, Deserialize)]
pub struct RecipeShading {
    pub palette: String,
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub bevel_px: Option<f32>,
    #[serde(default)]
    pub folds: Option<f32>,
    #[serde(default)]
    pub amplitude: Option<f32>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub seed: Option<u32>,
    #[serde(default)]
    pub density: Option<f32>,
    #[serde(default)]
    pub dither: Option<String>,
    #[serde(default)]
    pub ao_strength: Option<f32>,
}

/// Optional outline, selective outlining (sel-out), and inter-part seam configuration.
#[derive(Clone, Debug, Deserialize)]
pub struct RecipeOutline {
    #[serde(default)]
    pub placement: Option<String>,
    #[serde(default)]
    pub connectivity: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub palette: Option<String>,
    #[serde(default)]
    pub selout: Option<bool>,
    #[serde(default)]
    pub seam_against: Vec<String>,
}

/// Post-shading crisp pixel detail primitive.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecipeDetail {
    Pixels {
        #[serde(alias = "pixels")]
        points: Vec<[i32; 2]>,
        color: String,
        #[serde(default)]
        alpha_lock: Option<bool>,
    },
    Line {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: String,
        #[serde(default)]
        alpha_lock: Option<bool>,
    },
    Curve {
        points: Vec<[f32; 2]>,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        filled: bool,
        #[serde(default)]
        thickness: Option<u32>,
        color: String,
        #[serde(default)]
        alpha_lock: Option<bool>,
    },
    Rect {
        x: i32,
        y: i32,
        #[serde(alias = "w")]
        width: i32,
        #[serde(alias = "h")]
        height: i32,
        color: String,
        #[serde(default)]
        alpha_lock: Option<bool>,
    },
}

/// Single SDF node inside [`RecipeShape::SdfBoolean`].
#[derive(Clone, Debug, Deserialize)]
pub struct RecipeSdfNode {
    #[serde(default = "default_sdf_op")]
    pub op: String,
    #[serde(default)]
    pub k: Option<f32>,
    pub shape: String,
    #[serde(default)]
    pub cx: Option<f32>,
    #[serde(default)]
    pub cy: Option<f32>,
    #[serde(default)]
    pub r: Option<f32>,
    #[serde(default)]
    pub rx: Option<f32>,
    #[serde(default)]
    pub ry: Option<f32>,
    #[serde(default)]
    pub hx: Option<f32>,
    #[serde(default)]
    pub hy: Option<f32>,
    #[serde(default)]
    pub x0: Option<f32>,
    #[serde(default)]
    pub y0: Option<f32>,
    #[serde(default)]
    pub r0: Option<f32>,
    #[serde(default)]
    pub x1: Option<f32>,
    #[serde(default)]
    pub y1: Option<f32>,
    #[serde(default)]
    pub r1: Option<f32>,
    #[serde(default)]
    pub points: Option<Vec<[f32; 2]>>,
}

/// Geometry primitive inside a [`PartSpec`].
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecipeShape {
    Capsule {
        x0: f32,
        y0: f32,
        r0: f32,
        x1: f32,
        y1: f32,
        r1: f32,
        #[serde(default)]
        color: Option<String>,
    },
    LimbChain {
        joints: Vec<[f32; 3]>,
        #[serde(default)]
        color: Option<String>,
    },
    Curve {
        points: Vec<[f32; 2]>,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        filled: bool,
        #[serde(default)]
        thickness: Option<u32>,
        #[serde(default)]
        color: Option<String>,
    },
    SdfBoolean {
        nodes: Vec<RecipeSdfNode>,
        #[serde(default)]
        color: Option<String>,
    },
    Rect {
        x: i32,
        y: i32,
        #[serde(alias = "w")]
        width: i32,
        #[serde(alias = "h")]
        height: i32,
        #[serde(default)]
        color: Option<String>,
    },
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        #[serde(default)]
        color: Option<String>,
    },
    Polygon {
        points: Vec<[f32; 2]>,
        #[serde(default)]
        color: Option<String>,
    },
    CylindricalWrap {
        center_x: f32,
        y_top: i32,
        radius_x: f32,
        curvature_y: f32,
        #[serde(default)]
        yaw_deg: f32,
        legend: HashMap<String, Option<String>>,
        rows: Vec<String>,
    },
    AsciiMask {
        x: i32,
        y: i32,
        legend: HashMap<String, Option<String>>,
        rows: Vec<String>,
    },
}

/// Compiled pixel output for a single recipe part.
#[derive(Clone, Debug)]
pub struct CompiledPart {
    pub name: String,
    pub layer_name: String,
    pub buffer: PixelBuffer,
    pub opaque_pixels: usize,
}

/// Full compiled sprite output including per-part buffers, composite, autofix, and lint.
#[derive(Clone, Debug)]
pub struct CompiledSprite {
    pub width: usize,
    pub height: usize,
    pub resolved_palettes: HashMap<String, Vec<Color>>,
    pub parts: Vec<CompiledPart>,
    pub composite: PixelBuffer,
    pub autofix_summary: Option<AutoFixSummary>,
    pub lint_report: Option<LintReport>,
}

fn resolve_palettes(
    defs: &HashMap<String, PaletteDef>,
) -> Result<HashMap<String, Vec<Color>>, String> {
    let mut out = HashMap::with_capacity(defs.len());
    for (name, def) in defs {
        let colors = match def {
            PaletteDef::Colors(list) => {
                if list.is_empty() {
                    return Err(format!("palette '{name}' cannot be empty"));
                }
                let mut parsed = Vec::with_capacity(list.len());
                for hex in list {
                    parsed.push(parse_hex_color(hex)?);
                }
                parsed
            }
            PaletteDef::Synthesized {
                base,
                steps,
                l_min,
                l_max,
                shadow_cool_shift,
                light_warm_shift,
            } => {
                let base_color = parse_hex_color(base)?;
                let mut spec = RampSpec::from_base(base_color, *steps);
                if let Some(v) = l_min {
                    spec.l_min = *v;
                }
                if let Some(v) = l_max {
                    spec.l_max = *v;
                }
                if let Some(v) = shadow_cool_shift {
                    spec.shadow_cool_shift = *v;
                }
                if let Some(v) = light_warm_shift {
                    spec.light_warm_shift = *v;
                }
                synthesize_ramp(&spec)
            }
        };
        out.insert(name.clone(), colors);
    }
    Ok(out)
}

fn default_part_color(part: &PartSpec, resolved_palettes: &HashMap<String, Vec<Color>>) -> Color {
    if let Some(sh) = &part.shading {
        if let Some(ramp) = resolved_palettes.get(&sh.palette) {
            if !ramp.is_empty() {
                return ramp[ramp.len() / 2];
            }
        }
    }
    Color::rgb(128, 128, 128)
}

fn resolve_optional_color(
    opt: &Option<String>,
    fallback: Color,
    extra_allowed: &mut Vec<Color>,
) -> Result<Color, String> {
    match opt {
        Some(hex) => {
            let c = parse_hex_color(hex)?;
            if c.a > 0 {
                extra_allowed.push(c);
            }
            Ok(c)
        }
        None => Ok(fallback),
    }
}

fn parse_legend(
    legend: &HashMap<String, Option<String>>,
    extra_allowed: &mut Vec<Color>,
) -> Result<HashMap<char, Option<Color>>, String> {
    let mut map = HashMap::with_capacity(legend.len());
    for (k, v) in legend {
        let mut chars = k.chars();
        let ch = chars
            .next()
            .ok_or_else(|| "legend key cannot be empty".to_string())?;
        let col = match v {
            Some(hex) => {
                let c = parse_hex_color(hex)?;
                if c.a > 0 {
                    extra_allowed.push(c);
                }
                Some(c)
            }
            None => None,
        };
        map.insert(ch, col);
    }
    Ok(map)
}

fn build_sdf_node(node: &RecipeSdfNode) -> Result<SdfNode, String> {
    let op = match node.op.to_ascii_lowercase().as_str() {
        "union" => SdfOp::Union,
        "smooth_union" => SdfOp::SmoothUnion {
            k: node.k.unwrap_or(2.0),
        },
        "subtract" => SdfOp::Subtract,
        "intersect" => SdfOp::Intersect,
        other => return Err(format!("unknown sdf op '{other}'")),
    };

    let req = |v: Option<f32>, field: &str| -> Result<f32, String> {
        v.ok_or_else(|| format!("sdf shape '{}' missing required field '{field}'", node.shape))
    };

    let primitive = match node.shape.to_ascii_lowercase().as_str() {
        "circle" => SdfPrimitive::Circle {
            cx: req(node.cx, "cx")?,
            cy: req(node.cy, "cy")?,
            r: req(node.r, "r")?,
        },
        "ellipse" => SdfPrimitive::Ellipse {
            cx: req(node.cx, "cx")?,
            cy: req(node.cy, "cy")?,
            rx: req(node.rx, "rx")?,
            ry: req(node.ry, "ry")?,
        },
        "box" => SdfPrimitive::Box {
            cx: req(node.cx, "cx")?,
            cy: req(node.cy, "cy")?,
            hx: req(node.hx, "hx")?,
            hy: req(node.hy, "hy")?,
        },
        "rounded_box" => SdfPrimitive::RoundedBox {
            cx: req(node.cx, "cx")?,
            cy: req(node.cy, "cy")?,
            hx: req(node.hx, "hx")?,
            hy: req(node.hy, "hy")?,
            r: node.r.unwrap_or(1.0),
        },
        "capsule" => SdfPrimitive::Capsule {
            x0: req(node.x0, "x0")?,
            y0: req(node.y0, "y0")?,
            r0: req(node.r0, "r0")?,
            x1: req(node.x1, "x1")?,
            y1: req(node.y1, "y1")?,
            r1: req(node.r1, "r1")?,
        },
        "polygon" => SdfPrimitive::Polygon {
            points: node
                .points
                .clone()
                .ok_or_else(|| "sdf shape 'polygon' missing required field 'points'".to_string())?,
        },
        other => return Err(format!("unknown sdf shape '{other}'")),
    };

    Ok(SdfNode { op, primitive })
}

fn fill_rect(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: Color,
    constraints: &EditConstraints,
) {
    if width <= 0 || height <= 0 {
        return;
    }
    let x0 = x.max(rect.x);
    let y0 = y.max(rect.y);
    let x1 = (x + width).min(rect.right());
    let y1 = (y + height).min(rect.bottom());
    for py in y0..y1 {
        for px in x0..x1 {
            constraints.apply_pixel(buf, px, py, color, rect);
        }
    }
}

fn rasterize_shape(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    shape: &RecipeShape,
    fallback_color: Color,
    extra_allowed: &mut Vec<Color>,
) -> Result<(), String> {
    let constraints = EditConstraints::none();
    match shape {
        RecipeShape::Capsule {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
            color,
        } => {
            let col = resolve_optional_color(color, fallback_color, extra_allowed)?;
            draw_tapered_capsule(buf, rect, (*x0, *y0), *r0, (*x1, *y1), *r1, col, &constraints);
        }
        RecipeShape::LimbChain { joints, color } => {
            let col = resolve_optional_color(color, fallback_color, extra_allowed)?;
            let mapped: Vec<(f32, f32, f32)> = joints.iter().map(|j| (j[0], j[1], j[2])).collect();
            draw_limb_chain(buf, rect, &mapped, col, &constraints);
        }
        RecipeShape::Curve {
            points,
            closed,
            filled,
            thickness,
            color,
        } => {
            let col = resolve_optional_color(color, fallback_color, extra_allowed)?;
            let mapped: Vec<(f32, f32)> = points.iter().map(|p| (p[0], p[1])).collect();
            draw_pixel_perfect_curve(
                buf,
                rect,
                &mapped,
                col,
                *closed,
                *filled,
                thickness.unwrap_or(1),
                &constraints,
            );
        }
        RecipeShape::SdfBoolean { nodes, color } => {
            let col = resolve_optional_color(color, fallback_color, extra_allowed)?;
            let mut compiled_nodes = Vec::with_capacity(nodes.len());
            for n in nodes {
                compiled_nodes.push(build_sdf_node(n)?);
            }
            eval_sdf_boolean(buf, rect, &compiled_nodes, col, &constraints);
        }
        RecipeShape::Rect {
            x,
            y,
            width,
            height,
            color,
        } => {
            let col = resolve_optional_color(color, fallback_color, extra_allowed)?;
            fill_rect(buf, rect, *x, *y, *width, *height, col, &constraints);
        }
        RecipeShape::Ellipse {
            cx,
            cy,
            rx,
            ry,
            color,
        } => {
            let col = resolve_optional_color(color, fallback_color, extra_allowed)?;
            let node = SdfNode {
                op: SdfOp::Union,
                primitive: SdfPrimitive::Ellipse {
                    cx: *cx,
                    cy: *cy,
                    rx: *rx,
                    ry: *ry,
                },
            };
            eval_sdf_boolean(buf, rect, &[node], col, &constraints);
        }
        RecipeShape::Polygon { points, color } => {
            let col = resolve_optional_color(color, fallback_color, extra_allowed)?;
            let node = SdfNode {
                op: SdfOp::Union,
                primitive: SdfPrimitive::Polygon {
                    points: points.clone(),
                },
            };
            eval_sdf_boolean(buf, rect, &[node], col, &constraints);
        }
        RecipeShape::CylindricalWrap {
            center_x,
            y_top,
            radius_x,
            curvature_y,
            yaw_deg,
            legend,
            rows,
        } => {
            let map = parse_legend(legend, extra_allowed)?;
            let pattern: Vec<Vec<Option<Color>>> = rows
                .iter()
                .map(|row| row.chars().map(|ch| map.get(&ch).copied().flatten()).collect())
                .collect();
            draw_cylindrical_wrap(
                buf,
                rect,
                *center_x,
                *y_top,
                *radius_x,
                *curvature_y,
                *yaw_deg,
                &pattern,
                &constraints,
            );
        }
        RecipeShape::AsciiMask {
            x,
            y,
            legend,
            rows,
        } => {
            let map = parse_legend(legend, extra_allowed)?;
            for (ry, row) in rows.iter().enumerate() {
                for (rx, ch) in row.chars().enumerate() {
                    if let Some(Some(col)) = map.get(&ch) {
                        if col.a > 0 {
                            constraints.apply_pixel(buf, *x + rx as i32, *y + ry as i32, *col, rect);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn parse_symmetry_side(s: &str) -> Result<SymmetrySourceSide, String> {
    match s.to_ascii_lowercase().as_str() {
        "left_to_right" => Ok(SymmetrySourceSide::LeftToRight),
        "right_to_left" => Ok(SymmetrySourceSide::RightToLeft),
        other => Err(format!("unknown symmetry side '{other}'")),
    }
}

fn parse_shading_profile(sh: &RecipeShading) -> Result<ShadingProfile, String> {
    match sh.profile.to_ascii_lowercase().as_str() {
        "cylinder_v" | "cylinder_vertical" => Ok(ShadingProfile::CylinderVertical),
        "cylinder_h" | "cylinder_horizontal" => Ok(ShadingProfile::CylinderHorizontal),
        "dome" => Ok(ShadingProfile::Dome),
        "flat_bevel" => Ok(ShadingProfile::FlatBevel {
            bevel_px: sh.bevel_px.unwrap_or(2.0),
        }),
        "drape" => Ok(ShadingProfile::Drape {
            folds: sh.folds.unwrap_or(3.0),
            amplitude: sh.amplitude.unwrap_or(0.5),
        }),
        other => Err(format!("unknown shading profile '{other}'")),
    }
}

fn parse_material(sh: &RecipeShading) -> Result<MaterialKind, String> {
    match sh
        .material
        .as_deref()
        .unwrap_or("matte")
        .to_ascii_lowercase()
        .as_str()
    {
        "matte" => Ok(MaterialKind::Matte),
        "metal" => Ok(MaterialKind::Metal),
        "cloth" => Ok(MaterialKind::Cloth),
        "rough_cluster" => Ok(MaterialKind::RoughCluster {
            seed: sh.seed.unwrap_or(1),
            density: sh.density.unwrap_or(0.35),
        }),
        other => Err(format!("unknown shading material '{other}'")),
    }
}

fn parse_dither(dither: Option<&str>) -> Result<DitherKind, String> {
    match dither.unwrap_or("none").to_ascii_lowercase().as_str() {
        "none" => Ok(DitherKind::None),
        "bayer2x2" => Ok(DitherKind::Bayer2x2),
        "bayer4x4" => Ok(DitherKind::Bayer4x4),
        "checker" => Ok(DitherKind::Checker),
        "weave_h" => Ok(DitherKind::WeaveH),
        "diagonal" | "diagonal_slash" => Ok(DitherKind::DiagonalSlash),
        other => Err(format!("unknown dither mode '{other}'")),
    }
}

fn parse_outline_placement(placement: Option<&str>) -> Result<OutlinePlacement, String> {
    match placement.unwrap_or("outside").to_ascii_lowercase().as_str() {
        "outside" => Ok(OutlinePlacement::Outside),
        "inside" => Ok(OutlinePlacement::Inside),
        other => Err(format!("unknown outline placement '{other}'")),
    }
}

fn parse_outline_connectivity(conn: Option<&str>) -> Result<OutlineConnectivity, String> {
    match conn.unwrap_or("clean4").to_ascii_lowercase().as_str() {
        "clean4" => Ok(OutlineConnectivity::Clean4),
        "full8" => Ok(OutlineConnectivity::Full8),
        other => Err(format!("unknown outline connectivity '{other}'")),
    }
}

fn apply_detail(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    detail: &RecipeDetail,
    extra_allowed: &mut Vec<Color>,
) -> Result<(), String> {
    match detail {
        RecipeDetail::Pixels {
            points,
            color,
            alpha_lock,
        } => {
            let col = parse_hex_color(color)?;
            if col.a > 0 {
                extra_allowed.push(col);
            }
            let constraints = EditConstraints {
                alpha_lock: alpha_lock.unwrap_or(false),
                ..Default::default()
            };
            for &[x, y] in points {
                constraints.apply_pixel(buf, x, y, col, rect);
            }
        }
        RecipeDetail::Line {
            x0,
            y0,
            x1,
            y1,
            color,
            alpha_lock,
        } => {
            let col = parse_hex_color(color)?;
            if col.a > 0 {
                extra_allowed.push(col);
            }
            let constraints = EditConstraints {
                alpha_lock: alpha_lock.unwrap_or(false),
                ..Default::default()
            };
            for (x, y) in bresenham_points(*x0, *y0, *x1, *y1) {
                constraints.apply_pixel(buf, x, y, col, rect);
            }
        }
        RecipeDetail::Curve {
            points,
            closed,
            filled,
            thickness,
            color,
            alpha_lock,
        } => {
            let col = parse_hex_color(color)?;
            if col.a > 0 {
                extra_allowed.push(col);
            }
            let constraints = EditConstraints {
                alpha_lock: alpha_lock.unwrap_or(false),
                ..Default::default()
            };
            let mapped: Vec<(f32, f32)> = points.iter().map(|p| (p[0], p[1])).collect();
            draw_pixel_perfect_curve(
                buf,
                rect,
                &mapped,
                col,
                *closed,
                *filled,
                thickness.unwrap_or(1),
                &constraints,
            );
        }
        RecipeDetail::Rect {
            x,
            y,
            width,
            height,
            color,
            alpha_lock,
        } => {
            let col = parse_hex_color(color)?;
            if col.a > 0 {
                extra_allowed.push(col);
            }
            let constraints = EditConstraints {
                alpha_lock: alpha_lock.unwrap_or(false),
                ..Default::default()
            };
            fill_rect(buf, rect, *x, *y, *width, *height, col, &constraints);
        }
    }
    Ok(())
}

#[inline]
fn alpha_over(src: Color, dst: Color) -> Color {
    if src.a == 0 {
        return dst;
    }
    if src.a == 255 || dst.a == 0 {
        return src;
    }
    let sa = src.a as f32 / 255.0;
    let da = dst.a as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return Color::TRANSPARENT;
    }
    let blend = |sc: u8, dc: u8| -> u8 {
        let v = (sc as f32 * sa + dc as f32 * da * (1.0 - sa)) / out_a;
        v.round().clamp(0.0, 255.0) as u8
    };
    Color::rgba(
        blend(src.r, dst.r),
        blend(src.g, dst.g),
        blend(src.b, dst.b),
        (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Compile a declarative [`SpriteRecipe`] into per-part buffers, a composite buffer,
/// optional autofix summary, and optional lint report in local `0..width, 0..height` coordinates.
pub fn compile_recipe_into_buffers(
    recipe: &SpriteRecipe,
    width: usize,
    height: usize,
) -> Result<CompiledSprite, String> {
    if width == 0 || height == 0 {
        return Err("canvas dimensions must be non-zero".to_string());
    }

    let rect = Rect2i::new(0, 0, width as i32, height as i32);
    let resolved_palettes = resolve_palettes(&recipe.palettes)?;
    let mut extra_allowed_colors: Vec<Color> = Vec::new();

    // Pass 1: Geometry + Symmetry
    let mut buffers: Vec<PixelBuffer> = Vec::with_capacity(recipe.parts.len());
    for part in &recipe.parts {
        let mut buf = PixelBuffer::new(width, height);
        let fallback = default_part_color(part, &resolved_palettes);
        for shape in &part.shapes {
            rasterize_shape(&mut buf, rect, shape, fallback, &mut extra_allowed_colors)?;
        }
        if let Some(sym) = &part.symmetry {
            let side = parse_symmetry_side(&sym.side)?;
            apply_symmetry(
                &mut buf,
                rect,
                sym.axis_x,
                side,
                sym.far_scale,
                &EditConstraints::none(),
            );
        }
        buffers.push(buf);
    }

    // Build part name lookup for inter-part AO and articulation seams.
    let part_index: HashMap<&str, usize> = recipe
        .parts
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.name.as_str(), idx))
        .collect();

    let shadow_offset = (
        (-recipe.light_dir[0] * 2.0).round() as i32,
        (-recipe.light_dir[1] * 2.0).round() as i32,
    );

    // Pass 2: 2.5D Shading + Inter-Part AO
    for (i, part) in recipe.parts.iter().enumerate() {
        let Some(sh) = &part.shading else {
            continue;
        };
        let ramp = resolved_palettes.get(&sh.palette).cloned().ok_or_else(|| {
            format!(
                "part '{}' references unknown shading palette '{}'",
                part.name, sh.palette
            )
        })?;
        let opts = ShadingOptions {
            profile: parse_shading_profile(sh)?,
            light_dir: recipe.light_dir,
            ramp,
            material: parse_material(sh)?,
            dither: parse_dither(sh.dither.as_deref())?,
            ao_strength: sh.ao_strength.unwrap_or(0.45),
            target_color: None,
        };

        let mut target_buf = std::mem::replace(&mut buffers[i], PixelBuffer::new(0, 0));
        let mut occluders: Vec<(&PixelBuffer, (i32, i32))> = Vec::new();
        for (j, other) in recipe.parts.iter().enumerate() {
            if j != i && other.casts_shadow_on.iter().any(|t| t == &part.name) {
                occluders.push((&buffers[j], shadow_offset));
            }
        }
        apply_25d_shading(
            &mut target_buf,
            rect,
            &opts,
            &occluders,
            &EditConstraints::none(),
        );
        buffers[i] = target_buf;
    }

    // Pass 3: Outlines, Sel-Out & Articulation Seams
    for (i, part) in recipe.parts.iter().enumerate() {
        let Some(out) = &part.outline else {
            continue;
        };
        let outline_ramp = match &out.palette {
            Some(pal_name) => {
                let ramp = resolved_palettes.get(pal_name).cloned().ok_or_else(|| {
                    format!(
                        "part '{}' references unknown outline palette '{}'",
                        part.name, pal_name
                    )
                })?;
                Some(ramp)
            }
            None => None,
        };
        let base_outline_color = match &out.color {
            Some(hex) => {
                let c = parse_hex_color(hex)?;
                if c.a > 0 {
                    extra_allowed_colors.push(c);
                }
                c
            }
            None => {
                let fallback = outline_ramp
                    .as_ref()
                    .and_then(|r| r.first().copied())
                    .unwrap_or(Color::rgb(20, 18, 28));
                extra_allowed_colors.push(fallback);
                fallback
            }
        };

        let opts = OutlineOptions {
            placement: parse_outline_placement(out.placement.as_deref())?,
            connectivity: parse_outline_connectivity(out.connectivity.as_deref())?,
            color: base_outline_color,
            selout: out.selout.unwrap_or(false),
            light_dir: [recipe.light_dir[0], recipe.light_dir[1]],
            outline_ramp,
        };

        let mut target_buf = std::mem::replace(&mut buffers[i], PixelBuffer::new(0, 0));
        let mut seam_buffers: Vec<&PixelBuffer> = Vec::new();
        for seam_name in &out.seam_against {
            if let Some(&j) = part_index.get(seam_name.as_str()) {
                if j != i {
                    seam_buffers.push(&buffers[j]);
                }
            }
        }
        apply_outline(
            &mut target_buf,
            rect,
            &opts,
            &seam_buffers,
            &EditConstraints::none(),
        );
        buffers[i] = target_buf;
    }

    // Pass 4: Post-Shade Details & Optional Per-Part AutoFix
    let mut autofix_total = AutoFixSummary {
        pinholes_filled: 0,
        exterior_orphans_removed: 0,
        doubles_trimmed: 0,
        palette_pixels_snapped: 0,
    };
    let autofix_opts = AutoFixOptions {
        fill_pinholes: true,
        remove_exterior_orphans: true,
        trim_outline_doubles: false,
        snap_to_palette: None,
    };

    for (i, part) in recipe.parts.iter().enumerate() {
        for detail in &part.details {
            apply_detail(&mut buffers[i], rect, detail, &mut extra_allowed_colors)?;
        }
        if recipe.autofix {
            let summary = autofix_region(&mut buffers[i], rect, &autofix_opts);
            autofix_total.pinholes_filled += summary.pinholes_filled;
            autofix_total.exterior_orphans_removed += summary.exterior_orphans_removed;
            autofix_total.doubles_trimmed += summary.doubles_trimmed;
            autofix_total.palette_pixels_snapped += summary.palette_pixels_snapped;
        }
    }

    // Pass 5: Composite & Lint
    let mut composite = PixelBuffer::new(width, height);
    let mut compiled_parts = Vec::with_capacity(recipe.parts.len());
    for (part, buf) in recipe.parts.iter().zip(buffers.into_iter()) {
        let mut opaque_pixels = 0usize;
        for y in 0..height {
            for x in 0..width {
                let src = buf.get_pixel_unchecked(x, y);
                if src.a > 0 {
                    opaque_pixels += 1;
                    let dst = composite.get_pixel_unchecked(x, y);
                    composite.set_pixel_unchecked(x, y, alpha_over(src, dst));
                }
            }
        }
        compiled_parts.push(CompiledPart {
            name: part.name.clone(),
            layer_name: part.layer.clone().unwrap_or_else(|| part.name.clone()),
            buffer: buf,
            opaque_pixels,
        });
    }

    let lint_report = if recipe.run_lint {
        let mut seen = HashSet::new();
        let mut allowed = Vec::new();
        for ramp in resolved_palettes.values() {
            for &c in ramp {
                if c.a > 0 && seen.insert(c.to_packed()) {
                    allowed.push(c);
                }
            }
        }
        for c in extra_allowed_colors {
            if c.a > 0 && seen.insert(c.to_packed()) {
                allowed.push(c);
            }
        }
        let lint_opts = LintOptions {
            allowed_palette: if allowed.is_empty() {
                None
            } else {
                Some(allowed)
            },
            low_contrast_threshold: 0.0,
        };
        Some(lint_region(&composite, rect, &lint_opts))
    } else {
        None
    };

    Ok(CompiledSprite {
        width,
        height,
        resolved_palettes,
        parts: compiled_parts,
        composite,
        autofix_summary: if recipe.autofix {
            Some(autofix_total)
        } else {
            None
        },
        lint_report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_color_supports_all_short_and_long_forms() {
        assert_eq!(parse_hex_color("#f0a").unwrap(), Color::rgb(255, 0, 170));
        assert_eq!(
            parse_hex_color("#f0a8").unwrap(),
            Color::rgba(255, 0, 170, 136)
        );
        assert_eq!(
            parse_hex_color("#123456").unwrap(),
            Color::rgb(0x12, 0x34, 0x56)
        );
        assert_eq!(
            parse_hex_color("#12345678").unwrap(),
            Color::rgba(0x12, 0x34, 0x56, 0x78)
        );
        assert!(parse_hex_color("#12345").is_err());
        assert!(parse_hex_color("#zzzzzz").is_err());
    }

    #[test]
    fn compiles_multipart_sprite_with_cast_shadow_selout_details_and_lint() {
        let json = r##"{
            "light_dir": [-0.6, -0.6, 0.53],
            "palettes": {
                "armor": { "base": "#5b7c99", "steps": 5 },
                "trim": ["#1e1a24", "#463a52", "#8e7b9e", "#d6c8e0"]
            },
            "parts": [
                {
                    "name": "torso",
                    "shapes": [
                        { "type": "rect", "x": 10, "y": 14, "width": 12, "height": 14 }
                    ],
                    "shading": {
                        "palette": "armor",
                        "profile": "cylinder_v",
                        "material": "metal",
                        "ao_strength": 0.7
                    },
                    "outline": {
                        "placement": "outside",
                        "connectivity": "clean4",
                        "palette": "trim",
                        "selout": true,
                        "seam_against": ["head"]
                    },
                    "details": [
                        { "type": "line", "x0": 12, "y0": 20, "x1": 19, "y1": 20, "color": "#d6c8e0", "alpha_lock": true },
                        { "type": "pixels", "points": [[16, 17]], "color": "#f5d76e", "alpha_lock": true }
                    ]
                },
                {
                    "name": "head",
                    "layer": "character_head",
                    "shapes": [
                        { "type": "ellipse", "cx": 16.0, "cy": 10.0, "rx": 5.0, "ry": 5.0 }
                    ],
                    "shading": {
                        "palette": "armor",
                        "profile": "dome",
                        "material": "matte"
                    },
                    "casts_shadow_on": ["torso"],
                    "outline": {
                        "placement": "outside",
                        "palette": "trim",
                        "selout": true
                    }
                }
            ],
            "autofix": true,
            "run_lint": true
        }"##;

        let recipe: SpriteRecipe = serde_json::from_str(json).expect("valid recipe json");
        let compiled = compile_recipe_into_buffers(&recipe, 32, 32).expect("compile succeeds");

        assert_eq!(compiled.parts.len(), 2);
        assert_eq!(compiled.parts[0].layer_name, "torso");
        assert_eq!(compiled.parts[1].layer_name, "character_head");
        assert!(compiled.parts[0].opaque_pixels > 100);
        assert!(compiled.parts[1].opaque_pixels > 50);

        // Post-shade detail pixel must survive on torso & composite.
        assert_eq!(
            compiled.parts[0].buffer.get_pixel(16, 17),
            Some(Color::rgb(0xf5, 0xd7, 0x6e))
        );
        assert_eq!(
            compiled.composite.get_pixel(16, 17),
            Some(Color::rgb(0xf5, 0xd7, 0x6e))
        );

        // Lint report must be present and report zero palette leaks since selout used a palette.
        let report = compiled.lint_report.expect("lint report present");
        assert!(report.opaque_pixels > 150);
        assert!(
            report.palette_leaks.is_empty(),
            "expected no palette leaks, got {:?}",
            report.palette_leaks
        );
        assert!(compiled.autofix_summary.is_some());
    }

    #[test]
    fn cast_shadow_darkens_receiving_part_below_occluder() {
        let make_recipe = |casts: bool| {
            let casts_json = if casts { r#"["body"]"# } else { "[]" };
            format!(
                r##"{{
                "light_dir": [0.0, -1.0, 0.5],
                "palettes": {{
                    "cloth": ["#202030", "#454565", "#707098", "#a8a8cc", "#dcdcf0"]
                }},
                "parts": [
                    {{
                        "name": "body",
                        "shapes": [{{ "type": "rect", "x": 8, "y": 12, "width": 16, "height": 12 }}],
                        "shading": {{ "palette": "cloth", "profile": "flat_bevel", "ao_strength": 0.9 }}
                    }},
                    {{
                        "name": "hat",
                        "shapes": [{{ "type": "rect", "x": 8, "y": 6, "width": 16, "height": 6 }}],
                        "casts_shadow_on": {casts_json}
                    }}
                ],
                "autofix": false,
                "run_lint": false
            }}"##
            )
        };

        let r_no: SpriteRecipe = serde_json::from_str(&make_recipe(false)).unwrap();
        let r_yes: SpriteRecipe = serde_json::from_str(&make_recipe(true)).unwrap();

        let c_no = compile_recipe_into_buffers(&r_no, 32, 32).unwrap();
        let c_yes = compile_recipe_into_buffers(&r_yes, 32, 32).unwrap();

        // Sample a pixel directly under the hat (y=12, x=16): shadow should darken it.
        let p_no = c_no.parts[0].buffer.get_pixel(16, 12).unwrap();
        let p_yes = c_yes.parts[0].buffer.get_pixel(16, 12).unwrap();
        assert!(
            p_yes.r < p_no.r || p_yes.g < p_no.g || p_yes.b < p_no.b,
            "expected cast shadow to darken pixel: without={p_no:?}, with={p_yes:?}"
        );
    }
}
