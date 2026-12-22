//! Pure-core orthographic 8-direction voxel proxy renderer.
//!
//! Rasterizes simple 3D constructive primitives (`Box`, `Ellipsoid`, `Cylinder`,
//! `Voxel`) into a bounded 3D symbol grid (max `48×48×48`) and projects it
//! deterministically onto a 2D ASCII guide at any `(yaw_deg, pitch_deg)`.
//!
//! Pure core module: no UI crates, no filesystem I/O, deterministic and
//! headless-testable.

use serde::{Deserialize, Serialize};

use crate::core::assist::workflow::{assemble_grid, format_token_row, PaletteSymbolMap};

/// Maximum voxel grid extent along any axis.
pub const MAX_VOXEL_DIM: u32 = 48;

/// Maximum 2D output dimension along width or height.
pub const MAX_TARGET_DIM: usize = 512;

/// Constructive 3D primitive evaluated sequentially into a voxel grid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VoxelPrimitive {
    Box {
        min: [f32; 3],
        max: [f32; 3],
        sym: char,
        #[serde(default)]
        subtract: bool,
    },
    Ellipsoid {
        center: [f32; 3],
        radius: [f32; 3],
        sym: char,
        #[serde(default)]
        subtract: bool,
    },
    Cylinder {
        center_xz: [f32; 2],
        y_min: f32,
        y_max: f32,
        radius: f32,
        sym: char,
        #[serde(default)]
        subtract: bool,
    },
    Voxel {
        x: i32,
        y: i32,
        z: i32,
        sym: char,
    },
}

impl VoxelPrimitive {
    fn sym(&self) -> char {
        match *self {
            Self::Box { sym, .. }
            | Self::Ellipsoid { sym, .. }
            | Self::Cylinder { sym, .. }
            | Self::Voxel { sym, .. } => sym,
        }
    }
}

/// Complete 3D voxel proxy model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoxelModel {
    pub size: [u32; 3],
    pub primitives: Vec<VoxelPrimitive>,
}

/// Canonical 8-direction orthographic turnaround presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoxelDirection {
    Front,
    FrontRight,
    Right,
    BackRight,
    Back,
    BackLeft,
    Left,
    FrontLeft,
}

impl VoxelDirection {
    /// Yaw angle in degrees (`0°` = Front/S, `90°` = Right/E, `180°` = Back/N, `270°` = Left/W).
    pub const fn yaw_deg(self) -> f32 {
        match self {
            Self::Front => 0.0,
            Self::FrontRight => 45.0,
            Self::Right => 90.0,
            Self::BackRight => 135.0,
            Self::Back => 180.0,
            Self::BackLeft => 225.0,
            Self::Left => 270.0,
            Self::FrontLeft => 315.0,
        }
    }

    /// Parses a direction preset from canonical or compass aliases.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "front" | "s" | "south" => Some(Self::Front),
            "front_right" | "front-right" | "se" | "southeast" => Some(Self::FrontRight),
            "right" | "e" | "east" => Some(Self::Right),
            "back_right" | "back-right" | "ne" | "northeast" => Some(Self::BackRight),
            "back" | "n" | "north" => Some(Self::Back),
            "back_left" | "back-left" | "nw" | "northwest" => Some(Self::BackLeft),
            "left" | "w" | "west" => Some(Self::Left),
            "front_left" | "front-left" | "sw" | "southwest" => Some(Self::FrontLeft),
            _ => None,
        }
    }
}

/// Rendered 2D orthographic guide produced by [`render_voxel_guide`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoxelGuideOutput {
    pub width: usize,
    pub height: usize,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub rows: Vec<Vec<Option<char>>>,
    pub ascii_grid: String,
    pub filled_pixels: usize,
}

/// Rasterizes `model` into a bounded 3D voxel grid (`1..=48` per axis) and
/// performs deterministic orthographic raycasting onto `target_w × target_h`.
///
/// Coordinate convention:
/// - `+X` is screen-right at `yaw = 0°`, `+Y` is up (row `0` is top), `+Z` faces the viewer.
/// - Positive `yaw_deg` turns the subject's front (`+Z`) toward screen-right (`+X`),
///   matching `Front (0°) -> FrontRight (45°) -> Right (90°) -> Back (180°) -> Left (270°)`.
/// - Positive `pitch_deg` tilts the camera upward (looking down from above).
pub fn render_voxel_guide(
    model: &VoxelModel,
    yaw_deg: f32,
    pitch_deg: f32,
    target_w: usize,
    target_h: usize,
    spaced: bool,
    rulers: bool,
) -> Result<VoxelGuideOutput, String> {
    if target_w == 0 || target_h == 0 {
        return Err("target_w and target_h must be positive".to_string());
    }
    if target_w > MAX_TARGET_DIM || target_h > MAX_TARGET_DIM {
        return Err(format!(
            "target dimensions {target_w}x{target_h} exceed maximum {MAX_TARGET_DIM}x{MAX_TARGET_DIM}"
        ));
    }
    if !yaw_deg.is_finite() || !pitch_deg.is_finite() {
        return Err("yaw_deg and pitch_deg must be finite numbers".to_string());
    }
    for (idx, prim) in model.primitives.iter().enumerate() {
        let sym = prim.sym();
        if !PaletteSymbolMap::is_valid_symbol(sym) {
            return Err(format!(
                "primitive[{idx}] has invalid symbol '{sym}': must be ASCII graphic and not a digit, '.', or '?'"
            ));
        }
    }

    let sx = model.size[0].clamp(1, MAX_VOXEL_DIM) as usize;
    let sy = model.size[1].clamp(1, MAX_VOXEL_DIM) as usize;
    let sz = model.size[2].clamp(1, MAX_VOXEL_DIM) as usize;

    let grid = rasterize_model(sx, sy, sz, &model.primitives);

    let yaw = yaw_deg.to_radians();
    let pitch = pitch_deg.to_radians();
    let cos_y = yaw.cos();
    let sin_y = yaw.sin();
    let cos_p = pitch.cos();
    let sin_p = pitch.sin();

    // Uniform scale independent of yaw so turnaround sprite height stays constant across all 8 angles.
    let horiz = sx.max(sz) as f32;
    let scale = (horiz / target_w as f32).max(sy as f32 / target_h as f32);

    let half_x = sx as f32 * 0.5;
    let half_y = sy as f32 * 0.5;
    let half_z = sz as f32 * 0.5;
    let half_diag = 0.5 * ((sx * sx + sy * sy + sz * sz) as f32).sqrt() + 1.0;

    // Ray direction in model space corresponding to stepping from front (+z2) toward back (-z2):
    // As z2 decreases by dt (dz2 = -dt):
    //   dy1 = -dt * sin_p
    //   dz1 = -dt * cos_p
    //   dxm = -dz1 * sin_y =  dt * cos_p * sin_y
    //   dzm =  dz1 * cos_y = -dt * cos_p * cos_y
    let dir_x = cos_p * sin_y;
    let dir_y = -sin_p;
    let dir_z = -cos_p * cos_y;

    let step = 0.25f32;
    let mut rows = Vec::with_capacity(target_h);
    let mut row_strings = Vec::with_capacity(target_h);
    let mut filled_pixels = 0usize;

    for py in 0..target_h {
        let y2 = (target_h as f32 * 0.5 - (py as f32 + 0.5)) * scale;
        let mut row_cells = Vec::with_capacity(target_w);
        let mut row_tokens = Vec::with_capacity(target_w);

        for px in 0..target_w {
            let x2 = ((px as f32 + 0.5) - target_w as f32 * 0.5) * scale;

            // Point on the ray at z2 = 0 in model space (centered around 0).
            let ox = x2 * cos_y + y2 * sin_p * sin_y;
            let oy = y2 * cos_p;
            let oz = x2 * sin_y - y2 * sin_p * cos_y;

            let hit = if let Some((t_enter, t_exit)) = intersect_ray_aabb(
                [ox, oy, oz],
                [dir_x, dir_y, dir_z],
                [-half_x, -half_y, -half_z],
                [half_x, half_y, half_z],
            ) {
                let t0 = t_enter.max(-half_diag);
                let t1 = t_exit.min(half_diag);
                let mut found = None;
                let mut t = t0;
                while t <= t1 + 1e-4 {
                    let gx = (ox + dir_x * t + half_x).floor() as i32;
                    let gy = (oy + dir_y * t + half_y).floor() as i32;
                    let gz = (oz + dir_z * t + half_z).floor() as i32;
                    if gx >= 0
                        && gx < sx as i32
                        && gy >= 0
                        && gy < sy as i32
                        && gz >= 0
                        && gz < sz as i32
                    {
                        let idx = voxel_index(gx as usize, gy as usize, gz as usize, sx, sy);
                        if let Some(sym) = grid[idx] {
                            found = Some(sym);
                            break;
                        }
                    }
                    t += step;
                }
                found
            } else {
                None
            };

            if let Some(sym) = hit {
                filled_pixels += 1;
                row_cells.push(Some(sym));
                row_tokens.push(sym);
            } else {
                row_cells.push(None);
                row_tokens.push('.');
            }
        }

        row_strings.push(format_token_row(&row_tokens, spaced));
        rows.push(row_cells);
    }

    let ascii_grid = assemble_grid(&row_strings, target_w, spaced, rulers);
    Ok(VoxelGuideOutput {
        width: target_w,
        height: target_h,
        yaw_deg,
        pitch_deg,
        rows,
        ascii_grid,
        filled_pixels,
    })
}

fn voxel_index(x: usize, y: usize, z: usize, sx: usize, sy: usize) -> usize {
    (z * sy + y) * sx + x
}

fn rasterize_model(sx: usize, sy: usize, sz: usize, primitives: &[VoxelPrimitive]) -> Vec<Option<char>> {
    let mut grid = vec![None; sx * sy * sz];

    for prim in primitives {
        match *prim {
            VoxelPrimitive::Box {
                min,
                max,
                sym,
                subtract,
            } => {
                let lo = [min[0].min(max[0]), min[1].min(max[1]), min[2].min(max[2])];
                let hi = [min[0].max(max[0]), min[1].max(max[1]), min[2].max(max[2])];
                let value = (!subtract).then_some(sym);
                for z in 0..sz {
                    let cz = z as f32 + 0.5;
                    if cz < lo[2] || cz > hi[2] {
                        continue;
                    }
                    for y in 0..sy {
                        let cy = y as f32 + 0.5;
                        if cy < lo[1] || cy > hi[1] {
                            continue;
                        }
                        for x in 0..sx {
                            let cx = x as f32 + 0.5;
                            if cx >= lo[0] && cx <= hi[0] {
                                grid[voxel_index(x, y, z, sx, sy)] = value;
                            }
                        }
                    }
                }
            }
            VoxelPrimitive::Ellipsoid {
                center,
                radius,
                sym,
                subtract,
            } => {
                if radius[0] <= 0.0 || radius[1] <= 0.0 || radius[2] <= 0.0 {
                    continue;
                }
                let value = (!subtract).then_some(sym);
                for z in 0..sz {
                    let dz = (z as f32 + 0.5 - center[2]) / radius[2];
                    let dz2 = dz * dz;
                    if dz2 > 1.0 {
                        continue;
                    }
                    for y in 0..sy {
                        let dy = (y as f32 + 0.5 - center[1]) / radius[1];
                        let dyz2 = dy * dy + dz2;
                        if dyz2 > 1.0 {
                            continue;
                        }
                        for x in 0..sx {
                            let dx = (x as f32 + 0.5 - center[0]) / radius[0];
                            if dx * dx + dyz2 <= 1.0 {
                                grid[voxel_index(x, y, z, sx, sy)] = value;
                            }
                        }
                    }
                }
            }
            VoxelPrimitive::Cylinder {
                center_xz,
                y_min,
                y_max,
                radius,
                sym,
                subtract,
            } => {
                if radius <= 0.0 {
                    continue;
                }
                let ylo = y_min.min(y_max);
                let yhi = y_min.max(y_max);
                let r2 = radius * radius;
                let value = (!subtract).then_some(sym);
                for z in 0..sz {
                    let dz = z as f32 + 0.5 - center_xz[1];
                    let dz2 = dz * dz;
                    if dz2 > r2 {
                        continue;
                    }
                    for y in 0..sy {
                        let cy = y as f32 + 0.5;
                        if cy < ylo || cy > yhi {
                            continue;
                        }
                        for x in 0..sx {
                            let dx = x as f32 + 0.5 - center_xz[0];
                            if dx * dx + dz2 <= r2 {
                                grid[voxel_index(x, y, z, sx, sy)] = value;
                            }
                        }
                    }
                }
            }
            VoxelPrimitive::Voxel { x, y, z, sym } => {
                if x >= 0
                    && (x as usize) < sx
                    && y >= 0
                    && (y as usize) < sy
                    && z >= 0
                    && (z as usize) < sz
                {
                    grid[voxel_index(x as usize, y as usize, z as usize, sx, sy)] = Some(sym);
                }
            }
        }
    }

    grid
}

/// Slab intersection between a ray `o + t * d` and an axis-aligned box `[bmin, bmax]`.
fn intersect_ray_aabb(
    o: [f32; 3],
    d: [f32; 3],
    bmin: [f32; 3],
    bmax: [f32; 3],
) -> Option<(f32, f32)> {
    let mut tmin = f32::NEG_INFINITY;
    let mut tmax = f32::INFINITY;

    for axis in 0..3 {
        if d[axis].abs() < 1e-8 {
            if o[axis] < bmin[axis] || o[axis] > bmax[axis] {
                return None;
            }
        } else {
            let inv = 1.0 / d[axis];
            let mut t1 = (bmin[axis] - o[axis]) * inv;
            let mut t2 = (bmax[axis] - o[axis]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return None;
            }
        }
    }

    Some((tmin, tmax))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_presets_parse_and_map_yaw() {
        assert_eq!(VoxelDirection::from_name("front"), Some(VoxelDirection::Front));
        assert_eq!(VoxelDirection::from_name("S"), Some(VoxelDirection::Front));
        assert_eq!(VoxelDirection::from_name("SE"), Some(VoxelDirection::FrontRight));
        assert_eq!(VoxelDirection::from_name("east"), Some(VoxelDirection::Right));
        assert_eq!(VoxelDirection::from_name("back"), Some(VoxelDirection::Back));
        assert_eq!(VoxelDirection::from_name("NW"), Some(VoxelDirection::BackLeft));
        assert_eq!(VoxelDirection::from_name("W"), Some(VoxelDirection::Left));
        assert_eq!(VoxelDirection::from_name("front-left"), Some(VoxelDirection::FrontLeft));
        assert_eq!(VoxelDirection::from_name("unknown"), None);

        assert_eq!(VoxelDirection::Front.yaw_deg(), 0.0);
        assert_eq!(VoxelDirection::Right.yaw_deg(), 90.0);
        assert_eq!(VoxelDirection::Back.yaw_deg(), 180.0);
        assert_eq!(VoxelDirection::Left.yaw_deg(), 270.0);
    }

    #[test]
    fn orthographic_chirality_front_back_right_left() {
        // Asymmetric model: central torso 'b', nose on +Z 'n', right-side marker on +X 'r'.
        let model = VoxelModel {
            size: [8, 8, 8],
            primitives: vec![
                VoxelPrimitive::Box {
                    min: [3.0, 2.0, 3.0],
                    max: [5.0, 6.0, 5.0],
                    sym: 'b',
                    subtract: false,
                },
                VoxelPrimitive::Box {
                    min: [3.0, 4.0, 5.0],
                    max: [5.0, 5.0, 7.0],
                    sym: 'n',
                    subtract: false,
                },
                VoxelPrimitive::Box {
                    min: [5.0, 3.0, 3.0],
                    max: [7.0, 5.0, 5.0],
                    sym: 'r',
                    subtract: false,
                },
            ],
        };

        let front = render_voxel_guide(&model, 0.0, 0.0, 8, 8, false, false).unwrap();
        let back = render_voxel_guide(&model, 180.0, 0.0, 8, 8, false, false).unwrap();
        let right = render_voxel_guide(&model, 90.0, 0.0, 8, 8, false, false).unwrap();
        let left = render_voxel_guide(&model, 270.0, 0.0, 8, 8, false, false).unwrap();

        // At Front (0°): nose 'n' is visible in front of torso; 'r' is on right side (x >= 5).
        assert!(front.ascii_grid.contains('n'));
        assert_eq!(front.rows[4][6], Some('r'));

        // At Back (180°): nose 'n' is occluded behind torso; 'r' flips to left side (x <= 2).
        assert!(!back.ascii_grid.contains('n'));
        assert_eq!(back.rows[4][1], Some('r'));

        // At Right (90°): nose 'n' protrudes to screen-right (x >= 5).
        assert_eq!(right.rows[3][6], Some('n'));

        // At Left (270°): nose 'n' protrudes to screen-left (x <= 2).
        assert_eq!(left.rows[3][1], Some('n'));
    }

    #[test]
    fn subtraction_and_clamping_work_safely() {
        let model = VoxelModel {
            size: [100, 12, 12], // 100 clamps safely to 48
            primitives: vec![
                VoxelPrimitive::Cylinder {
                    center_xz: [24.0, 6.0],
                    y_min: 1.0,
                    y_max: 11.0,
                    radius: 4.0,
                    sym: 'c',
                    subtract: false,
                },
                VoxelPrimitive::Ellipsoid {
                    center: [24.0, 6.0, 6.0],
                    radius: [2.0, 2.0, 6.0],
                    sym: 'x',
                    subtract: true,
                },
                VoxelPrimitive::Voxel {
                    x: 24,
                    y: 6,
                    z: 9,
                    sym: 'v',
                },
            ],
        };

        let out = render_voxel_guide(&model, 45.0, 15.0, 16, 16, true, true).unwrap();
        assert_eq!(out.width, 16);
        assert_eq!(out.height, 16);
        assert!(out.filled_pixels > 0);
        assert!(out.ascii_grid.starts_with("    0 1 2 3"));
    }

    #[test]
    fn rejects_invalid_primitive_symbols() {
        for bad in ['.', '?', '0', '9', ' ', '\n', 'é'] {
            let model = VoxelModel {
                size: [8, 8, 8],
                primitives: vec![VoxelPrimitive::Box {
                    min: [2.0, 2.0, 2.0],
                    max: [6.0, 6.0, 6.0],
                    sym: bad,
                    subtract: false,
                }],
            };
            let err = render_voxel_guide(&model, 0.0, 0.0, 8, 8, false, false)
                .expect_err(&format!("expected invalid symbol {bad:?} to be rejected"));
            assert!(err.contains("invalid symbol"), "unexpected error: {err}");
        }

        let model = VoxelModel {
            size: [8, 8, 8],
            primitives: vec![VoxelPrimitive::Voxel {
                x: 4,
                y: 4,
                z: 4,
                sym: '5',
            }],
        };
        assert!(render_voxel_guide(&model, 0.0, 0.0, 8, 8, false, false).is_err());
    }
}
