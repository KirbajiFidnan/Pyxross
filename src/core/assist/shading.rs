//! Pixel-art outlines (including directional sel-out and articulation seams) and
//! directional 2.5D profile auto-shading with material responses and ordered dithering.
//!
//! Pure core module: strictly quantized palette output obeying `EditConstraints`.

use std::collections::VecDeque;
use std::f32::consts::PI;

use crate::core::assist::color_ramp::{color_to_oklab, oklab_to_color};
use crate::core::assist::constraints::EditConstraints;
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;

#[inline]
fn clamp_rect(buf: &PixelBuffer, rect: Rect2i) -> Rect2i {
    let canvas = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    rect.intersection(canvas)
}

/// Whether an outline is drawn onto adjacent transparent pixels or replaces silhouette edge pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlinePlacement {
    Outside,
    Inside,
}

/// Neighborhood connectivity used to detect silhouette edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlineConnectivity {
    Clean4,
    Full8,
}

/// Configuration for outline and directional sel-out generation.
#[derive(Clone, Debug)]
pub struct OutlineOptions {
    pub placement: OutlinePlacement,
    pub connectivity: OutlineConnectivity,
    pub color: Color,
    pub selout: bool,
    pub light_dir: [f32; 2],
    pub outline_ramp: Option<Vec<Color>>,
}

const OFFSETS_4: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
const OFFSETS_8: [(i32, i32); 8] = [
    (-1, 0),
    (1, 0),
    (0, -1),
    (0, 1),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

/// Apply an outside/inside outline (optionally directional sel-out) and articulation
/// seams against adjacent layers.
///
/// Snapshots the buffer first so newly written outline pixels never cascade.
pub fn apply_outline(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    opts: &OutlineOptions,
    seam_against: &[&PixelBuffer],
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty() {
        return 0;
    }

    let bw = buf.width() as i32;
    let bh = buf.height() as i32;

    // Snapshot with 1px halo so boundary neighbor reads never see newly written outline pixels.
    let snap_x0 = (clamped.x - 1).max(0);
    let snap_y0 = (clamped.y - 1).max(0);
    let snap_x1 = (clamped.right() + 1).min(bw);
    let snap_y1 = (clamped.bottom() + 1).min(bh);
    let sw = (snap_x1 - snap_x0) as usize;
    let sh = (snap_y1 - snap_y0) as usize;
    let mut snap = vec![Color::TRANSPARENT; sw * sh];
    for sy in 0..sh {
        let cy = (snap_y0 + sy as i32) as usize;
        for sx in 0..sw {
            let cx = (snap_x0 + sx as i32) as usize;
            if let Some(c) = buf.get_pixel(cx, cy) {
                snap[sy * sw + sx] = c;
            }
        }
    }

    let sample_snap = |x: i32, y: i32| -> Color {
        if x < snap_x0 || x >= snap_x1 || y < snap_y0 || y >= snap_y1 {
            return Color::TRANSPARENT;
        }
        snap[(y - snap_y0) as usize * sw + (x - snap_x0) as usize]
    };

    let l_len = opts.light_dir[0].hypot(opts.light_dir[1]);
    let (lx, ly) = if l_len > 1e-6 {
        (opts.light_dir[0] / l_len, opts.light_dir[1] / l_len)
    } else {
        (-0.707_106_77, -0.707_106_77)
    };

    let check_offsets: &[(i32, i32)] = match opts.connectivity {
        OutlineConnectivity::Clean4 => &OFFSETS_4,
        OutlineConnectivity::Full8 => &OFFSETS_8,
    };

    let mut written = 0usize;

    for y in clamped.y..clamped.bottom() {
        for x in clamped.x..clamped.right() {
            let cur = sample_snap(x, y);

            let (is_edge, nx_raw, ny_raw, ref_color) = match opts.placement {
                OutlinePlacement::Outside => {
                    if cur.a > 0 {
                        (false, 0.0, 0.0, cur)
                    } else {
                        let has_opaque = check_offsets
                            .iter()
                            .any(|&(dx, dy)| sample_snap(x + dx, y + dy).a > 0);
                        if !has_opaque {
                            (false, 0.0, 0.0, cur)
                        } else {
                            let mut nx = 0.0_f32;
                            let mut ny = 0.0_f32;
                            let mut sum_l = 0.0_f32;
                            let mut sum_a = 0.0_f32;
                            let mut sum_b = 0.0_f32;
                            let mut count = 0.0_f32;
                            for &(dx, dy) in &OFFSETS_8 {
                                let nc = sample_snap(x + dx, y + dy);
                                if nc.a > 0 {
                                    // Outward normal points from opaque neighbor toward (x, y).
                                    nx -= dx as f32;
                                    ny -= dy as f32;
                                    let lab = color_to_oklab(nc);
                                    sum_l += lab[0];
                                    sum_a += lab[1];
                                    sum_b += lab[2];
                                    count += 1.0;
                                }
                            }
                            let avg_col = if count > 0.0 {
                                oklab_to_color(sum_l / count, sum_a / count, sum_b / count, 255)
                            } else {
                                opts.color
                            };
                            (true, nx, ny, avg_col)
                        }
                    }
                }
                OutlinePlacement::Inside => {
                    if cur.a == 0 {
                        (false, 0.0, 0.0, cur)
                    } else {
                        let has_empty = check_offsets
                            .iter()
                            .any(|&(dx, dy)| sample_snap(x + dx, y + dy).a == 0);
                        if !has_empty {
                            (false, 0.0, 0.0, cur)
                        } else {
                            let mut nx = 0.0_f32;
                            let mut ny = 0.0_f32;
                            for &(dx, dy) in &OFFSETS_8 {
                                if sample_snap(x + dx, y + dy).a == 0 {
                                    nx += dx as f32;
                                    ny += dy as f32;
                                }
                            }
                            (true, nx, ny, cur)
                        }
                    }
                }
            };

            if is_edge {
                let out_color = if opts.selout {
                    let n_len = nx_raw.hypot(ny_raw);
                    let (nx, ny) = if n_len > 1e-6 {
                        (nx_raw / n_len, ny_raw / n_len)
                    } else {
                        (0.0, 0.0)
                    };
                    let ndotl = (nx * lx + ny * ly).clamp(-1.0, 1.0);
                    let lit = (ndotl * 0.5 + 0.5).clamp(0.0, 1.0);
                    if let Some(ramp) = &opts.outline_ramp {
                        if !ramp.is_empty() {
                            let idx = ((lit * (ramp.len() - 1) as f32).round() as usize)
                                .min(ramp.len() - 1);
                            ramp[idx]
                        } else {
                            let [l, a, b] = color_to_oklab(ref_color);
                            let delta_l = -0.36 + 0.16 * lit;
                            oklab_to_color((l + delta_l).clamp(0.04, 0.95), a * 0.9, b * 0.9, 255)
                        }
                    } else {
                        let [l, a, b] = color_to_oklab(ref_color);
                        // -0.20 on lit edge (lit=1.0), -0.36 on shadow edge (lit=0.0).
                        let delta_l = -0.36 + 0.16 * lit;
                        oklab_to_color((l + delta_l).clamp(0.04, 0.95), a * 0.9, b * 0.9, 255)
                    }
                } else {
                    opts.color
                };

                if constraints.apply_pixel(buf, x, y, out_color, clamped) {
                    written += 1;
                }
                continue;
            }

            // Articulation seam: darken interior opaque pixels 4-adjacent to any seam_against layer.
            if cur.a > 0 && !seam_against.is_empty() {
                let touches_seam = seam_against.iter().any(|other| {
                    let ow = other.width() as i32;
                    let oh = other.height() as i32;
                    OFFSETS_4.iter().any(|&(dx, dy)| {
                        let ox = x + dx;
                        let oy = y + dy;
                        ox >= 0
                            && oy >= 0
                            && ox < ow
                            && oy < oh
                            && other
                                .get_pixel(ox as usize, oy as usize)
                                .is_some_and(|c| c.a > 0)
                    })
                });
                if touches_seam {
                    let seam_color = if let Some(ramp) = &opts.outline_ramp {
                        if !ramp.is_empty() {
                            ramp[0]
                        } else {
                            let [l, a, b] = color_to_oklab(cur);
                            oklab_to_color((l - 0.32).clamp(0.04, 0.95), a * 0.9, b * 0.9, 255)
                        }
                    } else if opts.selout {
                        let [l, a, b] = color_to_oklab(cur);
                        oklab_to_color((l - 0.32).clamp(0.04, 0.95), a * 0.9, b * 0.9, 255)
                    } else {
                        opts.color
                    };
                    if constraints.apply_pixel(buf, x, y, seam_color, clamped) {
                        written += 1;
                    }
                }
            }
        }
    }

    written
}

/// 2.5D geometric normal profile for directional auto-shading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShadingProfile {
    CylinderVertical,
    CylinderHorizontal,
    Dome,
    FlatBevel { bevel_px: f32 },
    Drape { folds: f32, amplitude: f32 },
}

/// Surface material response curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MaterialKind {
    Matte,
    Metal,
    Cloth,
    RoughCluster { seed: u32, density: f32 },
}

/// Ordered dithering pattern applied when quantizing onto a color ramp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DitherKind {
    None,
    Bayer2x2,
    Bayer4x4,
    Checker,
    WeaveH,
    DiagonalSlash,
}

/// Configuration for directional 2.5D profile auto-shading.
#[derive(Clone, Debug)]
pub struct ShadingOptions {
    pub profile: ShadingProfile,
    pub light_dir: [f32; 3],
    pub ramp: Vec<Color>,
    pub material: MaterialKind,
    pub dither: DitherKind,
    pub ao_strength: f32,
    pub target_color: Option<Color>,
}

const BAYER_2X2: [[u8; 2]; 2] = [[0, 2], [3, 1]];
const BAYER_4X4: [[u8; 4]; 4] = [
    [0, 8, 2, 10],
    [12, 4, 14, 6],
    [3, 11, 1, 9],
    [15, 7, 13, 5],
];

#[inline]
fn dither_threshold(kind: DitherKind, x: i32, y: i32) -> f32 {
    match kind {
        DitherKind::None => 0.0,
        DitherKind::Bayer2x2 => {
            let v = BAYER_2X2[y.rem_euclid(2) as usize][x.rem_euclid(2) as usize];
            (v as f32 + 0.5) / 4.0 - 0.5
        }
        DitherKind::Bayer4x4 => {
            let v = BAYER_4X4[y.rem_euclid(4) as usize][x.rem_euclid(4) as usize];
            (v as f32 + 0.5) / 16.0 - 0.5
        }
        DitherKind::Checker => {
            if (x + y).rem_euclid(2) == 0 {
                0.25
            } else {
                -0.25
            }
        }
        DitherKind::WeaveH => {
            let mx = x.rem_euclid(4);
            let my = y.rem_euclid(2);
            if (my == 0 && mx < 2) || (my == 1 && mx >= 2) {
                0.25
            } else {
                -0.25
            }
        }
        DitherKind::DiagonalSlash => match (x + y).rem_euclid(3) {
            0 => -0.33,
            1 => 0.0,
            _ => 0.33,
        },
    }
}

/// Deterministic hash on 2x2 cluster coordinates returning a value in `[-1.0, 1.0]`.
#[inline]
fn cluster_hash(cx: i32, cy: i32, seed: u32) -> f32 {
    let mut h = (cx as u32).wrapping_mul(0x9E37_79B1)
        ^ (cy as u32).wrapping_mul(0x85EB_CA77)
        ^ seed.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    let unit = (h & 0xFFFF) as f32 / 65535.0;
    unit * 2.0 - 1.0
}

fn compute_boundary_distances(mask: &[bool], w: usize, h: usize) -> Vec<u16> {
    let mut dist = vec![u16::MAX; w * h];
    let mut queue = VecDeque::new();

    for ly in 0..h {
        for lx in 0..w {
            let idx = ly * w + lx;
            if !mask[idx] {
                continue;
            }
            let is_edge = lx == 0
                || ly == 0
                || lx + 1 == w
                || ly + 1 == h
                || !mask[idx - 1]
                || !mask[idx + 1]
                || !mask[idx - w]
                || !mask[idx + w];
            if is_edge {
                dist[idx] = 0;
                queue.push_back((lx, ly));
            }
        }
    }

    while let Some((lx, ly)) = queue.pop_front() {
        let d = dist[ly * w + lx];
        let next_d = d.saturating_add(1);
        for &(dx, dy) in &OFFSETS_4 {
            let nx = lx as i32 + dx;
            let ny = ly as i32 + dy;
            if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                continue;
            }
            let nidx = ny as usize * w + nx as usize;
            if mask[nidx] && next_d < dist[nidx] {
                dist[nidx] = next_d;
                queue.push_back((nx as usize, ny as usize));
            }
        }
    }

    dist
}

/// Apply directional 2.5D profile auto-shading onto `buf` within `rect`, strictly
/// quantizing output colors onto `opts.ramp` (darkest `0` to brightest `n - 1`).
///
/// Computes per-contiguous-run horizontal and vertical spans so separated shapes
/// (such as two legs) shade independently with directional lighting rather than
/// pillow-shading.
pub fn apply_25d_shading(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    opts: &ShadingOptions,
    occluders: &[(&PixelBuffer, (i32, i32))],
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty() || opts.ramp.is_empty() {
        return 0;
    }

    let w = clamped.w as usize;
    let h = clamped.h as usize;

    let mut mask = vec![false; w * h];
    for ly in 0..h {
        let cy = (clamped.y + ly as i32) as usize;
        for lx in 0..w {
            let cx = (clamped.x + lx as i32) as usize;
            if let Some(c) = buf.get_pixel(cx, cy) {
                if c.a > 0 && opts.target_color.is_none_or(|tc| tc == c) {
                    mask[ly * w + lx] = true;
                }
            }
        }
    }

    // Per-contiguous-run horizontal spans [x0..=x1] on each row.
    let mut h_span = vec![(0usize, 0usize); w * h];
    for ly in 0..h {
        let mut lx = 0;
        while lx < w {
            if !mask[ly * w + lx] {
                lx += 1;
                continue;
            }
            let start = lx;
            while lx + 1 < w && mask[ly * w + lx + 1] {
                lx += 1;
            }
            let end = lx;
            for x in start..=end {
                h_span[ly * w + x] = (start, end);
            }
            lx += 1;
        }
    }

    // Per-contiguous-run vertical spans [y0..=y1] on each column.
    let mut v_span = vec![(0usize, 0usize); w * h];
    for lx in 0..w {
        let mut ly = 0;
        while ly < h {
            if !mask[ly * w + lx] {
                ly += 1;
                continue;
            }
            let start = ly;
            while ly + 1 < h && mask[(ly + 1) * w + lx] {
                ly += 1;
            }
            let end = ly;
            for y in start..=end {
                v_span[y * w + lx] = (start, end);
            }
            ly += 1;
        }
    }

    let need_dist = matches!(opts.profile, ShadingProfile::FlatBevel { .. })
        || matches!(opts.material, MaterialKind::Metal);
    let dist_map = if need_dist {
        compute_boundary_distances(&mask, w, h)
    } else {
        Vec::new()
    };

    let ld = opts.light_dir;
    let l_len = (ld[0] * ld[0] + ld[1] * ld[1] + ld[2] * ld[2]).sqrt();
    let light = if l_len > 1e-6 {
        [ld[0] / l_len, ld[1] / l_len, ld[2] / l_len]
    } else {
        [-0.577_350_26, -0.577_350_26, 0.577_350_26]
    };

    let n = opts.ramp.len();
    let ao_strength = opts.ao_strength.clamp(0.0, 1.0);
    let mut written = 0usize;

    for ly in 0..h {
        let y = clamped.y + ly as i32;
        for lx in 0..w {
            let idx = ly * w + lx;
            if !mask[idx] {
                continue;
            }
            let x = clamped.x + lx as i32;

            let (nx, ny, nz) = match opts.profile {
                ShadingProfile::CylinderVertical => {
                    let (x0, x1) = h_span[idx];
                    let u = if x1 > x0 {
                        ((lx - x0) as f32 / (x1 - x0) as f32) * 2.0 - 1.0
                    } else {
                        0.0
                    };
                    let nx = (u * 0.92).clamp(-0.98, 0.98);
                    let nz = (1.0 - nx * nx).max(0.0).sqrt();
                    (nx, 0.0, nz)
                }
                ShadingProfile::CylinderHorizontal => {
                    let (y0, y1) = v_span[idx];
                    let v = if y1 > y0 {
                        ((ly - y0) as f32 / (y1 - y0) as f32) * 2.0 - 1.0
                    } else {
                        0.0
                    };
                    let ny = (v * 0.92).clamp(-0.98, 0.98);
                    let nz = (1.0 - ny * ny).max(0.0).sqrt();
                    (0.0, ny, nz)
                }
                ShadingProfile::Dome => {
                    let (x0, x1) = h_span[idx];
                    let (y0, y1) = v_span[idx];
                    let mut u = if x1 > x0 {
                        ((lx - x0) as f32 / (x1 - x0) as f32) * 2.0 - 1.0
                    } else {
                        0.0
                    };
                    let mut v = if y1 > y0 {
                        ((ly - y0) as f32 / (y1 - y0) as f32) * 2.0 - 1.0
                    } else {
                        0.0
                    };
                    let r2 = u * u + v * v;
                    if r2 > 0.95 {
                        let s = (0.95 / r2).sqrt();
                        u *= s;
                        v *= s;
                    }
                    let nx = u * 0.9;
                    let ny = v * 0.9;
                    let nz = (1.0 - nx * nx - ny * ny).max(0.05).sqrt();
                    (nx, ny, nz)
                }
                ShadingProfile::FlatBevel { bevel_px } => {
                    let d = dist_map[idx] as f32;
                    let bp = bevel_px.max(1.0);
                    if d >= bp {
                        (0.0, 0.0, 1.0)
                    } else {
                        let mut gx = 0.0_f32;
                        let mut gy = 0.0_f32;
                        for &(dx, dy) in &OFFSETS_8 {
                            let nxi = lx as i32 + dx;
                            let nyi = ly as i32 + dy;
                            let nd = if nxi < 0 || nyi < 0 || nxi >= w as i32 || nyi >= h as i32 {
                                -1.0
                            } else {
                                let nidx = nyi as usize * w + nxi as usize;
                                if mask[nidx] {
                                    dist_map[nidx] as f32
                                } else {
                                    -1.0
                                }
                            };
                            if nd < d {
                                gx += dx as f32;
                                gy += dy as f32;
                            }
                        }
                        let glen = gx.hypot(gy);
                        if glen > 1e-6 {
                            let slope = 1.0 - (d / bp).clamp(0.0, 1.0);
                            let nx_r = (gx / glen) * slope * 0.85;
                            let ny_r = (gy / glen) * slope * 0.85;
                            let nz_r = (1.0 - nx_r * nx_r - ny_r * ny_r).max(0.1).sqrt();
                            (nx_r, ny_r, nz_r)
                        } else {
                            (0.0, 0.0, 1.0)
                        }
                    }
                }
                ShadingProfile::Drape { folds, amplitude } => {
                    let (x0, x1) = h_span[idx];
                    let u = if x1 > x0 {
                        ((lx - x0) as f32 / (x1 - x0) as f32) * 2.0 - 1.0
                    } else {
                        0.0
                    };
                    let f = folds.max(0.5);
                    let amp = amplitude.clamp(0.0, 1.5);
                    let phase = u * f * PI + ly as f32 * 0.12;
                    let nx_r = u * 0.7 + phase.cos() * amp * 0.55;
                    let ny_r = phase.sin() * amp * 0.15;
                    let nz_r = 1.0_f32;
                    let inv = 1.0 / (nx_r * nx_r + ny_r * ny_r + nz_r * nz_r).sqrt();
                    (nx_r * inv, ny_r * inv, nz_r * inv)
                }
            };

            let ndotl = nx * light[0] + ny * light[1] + nz * light[2];
            let mut lit = (ndotl * 0.5 + 0.5).clamp(0.0, 1.0);

            // Ambient occlusion from external occluder layers.
            if !occluders.is_empty() && ao_strength > 0.0 {
                let mut occ = 0.0_f32;
                for &(occ_buf, (ox, oy)) in occluders {
                    let ow = occ_buf.width() as i32;
                    let oh = occ_buf.height() as i32;
                    let base_x = x - ox;
                    let base_y = y - oy;
                    if base_x >= 0
                        && base_y >= 0
                        && base_x < ow
                        && base_y < oh
                        && occ_buf
                            .get_pixel(base_x as usize, base_y as usize)
                            .is_some_and(|c| c.a > 0)
                    {
                        occ = 1.0;
                        break;
                    }
                    for &(dx, dy) in &OFFSETS_4 {
                        let qx = base_x + dx;
                        let qy = base_y + dy;
                        if qx >= 0
                            && qy >= 0
                            && qx < ow
                            && qy < oh
                            && occ_buf
                                .get_pixel(qx as usize, qy as usize)
                                .is_some_and(|c| c.a > 0)
                        {
                            occ = occ.max(0.65);
                        }
                    }
                }
                lit = (lit - occ * ao_strength * 0.45).clamp(0.0, 1.0);
            }

            // Material response curve.
            match opts.material {
                MaterialKind::Matte => {}
                MaterialKind::Cloth => {
                    lit = (0.12 + lit * 0.76).clamp(0.0, 1.0);
                }
                MaterialKind::Metal => {
                    lit = lit * lit * (3.0 - 2.0 * lit);
                }
                MaterialKind::RoughCluster { seed, density } => {
                    let h_val = cluster_hash(x.div_euclid(2), y.div_euclid(2), seed);
                    lit = (lit + h_val * density.clamp(0.0, 1.0) * 0.25).clamp(0.0, 1.0);
                }
            }

            let ramp_idx = if n == 1 {
                0
            } else {
                let thresh = dither_threshold(opts.dither, x, y);
                let scaled = lit * (n - 1) as f32 + thresh * 0.85;
                let mut ri = (scaled.round() as isize).clamp(0, (n - 1) as isize) as usize;

                if matches!(opts.material, MaterialKind::Metal) {
                    if lit > 0.85 {
                        ri = n - 1;
                    } else if lit < 0.22 && dist_map[idx] == 0 && n >= 3 && ri == 0 {
                        ri = 1;
                    }
                }
                ri
            };

            if constraints.apply_pixel(buf, x, y, opts.ramp[ramp_idx], clamped) {
                written += 1;
            }
        }
    }

    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ramp() -> Vec<Color> {
        vec![
            Color::rgb(25, 30, 50),
            Color::rgb(65, 85, 115),
            Color::rgb(125, 155, 185),
            Color::rgb(195, 215, 230),
            Color::rgb(245, 250, 255),
        ]
    }

    #[test]
    fn cylinder_vertical_is_directional_not_pillow_shaded() {
        let mut buf = PixelBuffer::new(32, 24);
        let rect = Rect2i::new(0, 0, 32, 24);
        let base = Color::rgb(120, 120, 120);
        // Two separated legs to verify per-contiguous-run spans.
        for y in 4..20 {
            for x in 4..12 {
                buf.set_pixel(x, y, base);
            }
            for x in 20..28 {
                buf.set_pixel(x, y, base);
            }
        }

        let ramp = test_ramp();
        let opts = ShadingOptions {
            profile: ShadingProfile::CylinderVertical,
            light_dir: [-0.85, -0.2, 0.45],
            ramp: ramp.clone(),
            material: MaterialKind::Matte,
            dither: DitherKind::None,
            ao_strength: 0.0,
            target_color: None,
        };

        let written = apply_25d_shading(&mut buf, rect, &opts, &[], &EditConstraints::none());
        assert_eq!(written, 16 * 8 * 2);

        // On BOTH legs, the left edge must be strictly brighter than the right edge.
        let luma = |c: Color| color_to_oklab(c)[0];
        let left_leg_l = luma(buf.get_pixel(4, 12).unwrap());
        let left_leg_r = luma(buf.get_pixel(11, 12).unwrap());
        let right_leg_l = luma(buf.get_pixel(20, 12).unwrap());
        let right_leg_r = luma(buf.get_pixel(27, 12).unwrap());

        assert!(
            left_leg_l > left_leg_r + 0.25,
            "left leg should be directional (L={left_leg_l} vs R={left_leg_r})"
        );
        assert!(
            right_leg_l > right_leg_r + 0.25,
            "right leg should shade independently (L={right_leg_l} vs R={right_leg_r})"
        );
        // Every shaded pixel must be strictly in the ramp.
        for y in 4..20 {
            for x in 4..12 {
                assert!(ramp.contains(&buf.get_pixel(x, y).unwrap()));
            }
        }
    }

    #[test]
    fn metal_produces_specular_highlight_and_dark_edge_bounce_light() {
        let mut buf = PixelBuffer::new(24, 16);
        let rect = Rect2i::new(0, 0, 24, 16);
        for y in 3..13 {
            for x in 4..20 {
                buf.set_pixel(x, y, Color::rgb(128, 128, 128));
            }
        }
        let ramp = test_ramp();
        let opts = ShadingOptions {
            profile: ShadingProfile::CylinderVertical,
            light_dir: [-0.95, 0.0, 0.3],
            ramp: ramp.clone(),
            material: MaterialKind::Metal,
            dither: DitherKind::None,
            ao_strength: 0.0,
            target_color: None,
        };
        apply_25d_shading(&mut buf, rect, &opts, &[], &EditConstraints::none());

        // Lit left edge hits specular highlight ramp[n - 1].
        assert_eq!(buf.get_pixel(4, 8), Some(ramp[4]));
        // Shadow interior near dark edge is darkest ramp[0].
        assert_eq!(buf.get_pixel(18, 8), Some(ramp[0]));
        // Far-right 1px silhouette boundary gets bounce light ramp[1].
        assert_eq!(buf.get_pixel(19, 8), Some(ramp[1]));
    }

    #[test]
    fn selout_outline_varies_directionally_with_light() {
        let mut buf = PixelBuffer::new(20, 20);
        let rect = Rect2i::new(0, 0, 20, 20);
        let fill = Color::rgb(160, 140, 120);
        for y in 6..14 {
            for x in 6..14 {
                buf.set_pixel(x, y, fill);
            }
        }

        let opts = OutlineOptions {
            placement: OutlinePlacement::Outside,
            connectivity: OutlineConnectivity::Clean4,
            color: Color::BLACK,
            selout: true,
            light_dir: [-1.0, -1.0],
            outline_ramp: None,
        };
        let written = apply_outline(&mut buf, rect, &opts, &[], &EditConstraints::none());
        assert_eq!(written, 32);

        let top_lit = buf.get_pixel(10, 5).unwrap();
        let bottom_shadow = buf.get_pixel(10, 14).unwrap();
        assert!(top_lit.a == 255 && bottom_shadow.a == 255);
        assert!(
            color_to_oklab(top_lit)[0] > color_to_oklab(bottom_shadow)[0] + 0.05,
            "lit outline ({top_lit:?}) should be lighter than shadow outline ({bottom_shadow:?})"
        );
    }
}
