//! Pixel-art quality linter and conservative topology-safe autofix.
//!
//! Pure core module: detects exterior orphans, isolated interior details,
//! pinholes, L-corner outline doubles, silhouette jaggies, color banding,
//! pillow shading, palette leaks, low-contrast pairs, and border clipping.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::core::assist::color_ramp::{color_to_oklab, nearest_palette_color, oklab_distance};
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;

/// Options controlling pixel-art lint checks.
#[derive(Clone, Debug, Default)]
pub struct LintOptions {
    /// When set, any opaque pixel whose exact RGBA color is absent from this
    /// palette is reported in `LintReport::palette_leaks`.
    pub allowed_palette: Option<Vec<Color>>,
    /// OKLab Euclidean distance threshold below which two distinct opaque
    /// colors are reported as a low-contrast pair. Defaults to `0.03` when `<= 0.0`.
    pub low_contrast_threshold: f32,
}

/// A pair of distinct opaque colors whose perceptual OKLab separation is below threshold.
#[derive(Clone, Debug, serde::Serialize)]
pub struct LowContrastPair {
    pub color_a: [u8; 4],
    pub color_b: [u8; 4],
    pub oklab_distance: f32,
}

/// Counts of opaque pixels touching each edge of the linted region.
#[derive(Clone, Debug, serde::Serialize)]
pub struct BorderClipping {
    pub top: usize,
    pub bottom: usize,
    pub left: usize,
    pub right: usize,
}

/// Comprehensive pixel-art lint report for a canvas region.
#[derive(Clone, Debug, serde::Serialize)]
pub struct LintReport {
    pub rect: [i32; 4],
    pub opaque_pixels: usize,
    pub unique_colors: usize,
    pub exterior_orphans: Vec<[i32; 2]>,
    pub isolated_detail_pixels: Vec<[i32; 2]>,
    pub pinholes: Vec<[i32; 2]>,
    pub doubles: Vec<[i32; 2]>,
    pub jaggies: Vec<[i32; 2]>,
    pub banding_runs: usize,
    pub pillow_shading_warning: bool,
    pub pillow_shading_score: f32,
    pub palette_leaks: Vec<[i32; 2]>,
    pub low_contrast_pairs: Vec<LowContrastPair>,
    pub border_clipping: BorderClipping,
}

/// Options controlling conservative automatic cleanup in `autofix_region`.
#[derive(Clone, Debug)]
pub struct AutoFixOptions {
    pub fill_pinholes: bool,
    pub remove_exterior_orphans: bool,
    pub trim_outline_doubles: bool,
    pub snap_to_palette: Option<Vec<Color>>,
}

impl Default for AutoFixOptions {
    fn default() -> Self {
        Self {
            fill_pinholes: true,
            remove_exterior_orphans: true,
            trim_outline_doubles: true,
            snap_to_palette: None,
        }
    }
}

/// Summary of pixel edits performed by `autofix_region`.
#[derive(Clone, Debug, serde::Serialize)]
pub struct AutoFixSummary {
    pub pinholes_filled: usize,
    pub exterior_orphans_removed: usize,
    pub doubles_trimmed: usize,
    pub palette_pixels_snapped: usize,
}

#[inline]
fn pixel_at(buf: &PixelBuffer, x: i32, y: i32) -> Color {
    if x < 0 || y < 0 {
        return Color::TRANSPARENT;
    }
    buf.get_pixel(x as usize, y as usize)
        .unwrap_or(Color::TRANSPARENT)
}

#[inline]
fn clamp_to_canvas(buf: &PixelBuffer, rect: Rect2i) -> Rect2i {
    let canvas_rect = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    rect.intersection(canvas_rect)
}

/// Returns true if all 8-neighbors of `(x, y)` with color `target` remain mutually
/// 8-connected after `(x, y)` is removed.
fn neighbors_remain_8_connected(buf: &PixelBuffer, x: i32, y: i32, target: Color) -> bool {
    let mut nbrs: [(i32, i32); 8] = [(0, 0); 8];
    let mut count = 0usize;
    for dy in -1..=1 {
        for dx in -1..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            if pixel_at(buf, x + dx, y + dy) == target {
                nbrs[count] = (dx, dy);
                count += 1;
            }
        }
    }
    if count <= 1 {
        return true;
    }

    let mut visited = [false; 8];
    let mut stack = [0usize; 8];
    let mut sp = 0usize;
    visited[0] = true;
    stack[sp] = 0;
    sp += 1;
    let mut reached = 1usize;

    while sp > 0 {
        sp -= 1;
        let cur = stack[sp];
        let (cx, cy) = nbrs[cur];
        for i in 0..count {
            if !visited[i] {
                let (nx, ny) = nbrs[i];
                if (cx - nx).abs() <= 1 && (cy - ny).abs() <= 1 {
                    visited[i] = true;
                    stack[sp] = i;
                    sp += 1;
                    reached += 1;
                }
            }
        }
    }

    reached == count
}

/// Returns true if `(x, y)` is a true L-corner staircase double of its own color `c`
/// whose removal preserves 8-connectivity of its same-color neighbors.
fn is_l_corner_double(buf: &PixelBuffer, x: i32, y: i32, c: Color) -> bool {
    if c.a == 0 {
        return false;
    }
    const CORNERS: [(i32, i32); 4] = [(-1, -1), (1, -1), (-1, 1), (1, 1)];
    let mut matches_corner = false;
    for (dx, dy) in CORNERS {
        let diag = pixel_at(buf, x + dx, y + dy);
        let filled_block_corner = diag.a > 0
            && (pixel_at(buf, x + 2 * dx, y + dy) == c
                || pixel_at(buf, x + dx, y + 2 * dy) == c);
        if pixel_at(buf, x + dx, y) == c
            && pixel_at(buf, x, y + dy) == c
            && diag != c
            && !filled_block_corner
            && pixel_at(buf, x - dx, y) != c
            && pixel_at(buf, x, y - dy) != c
        {
            matches_corner = true;
            break;
        }
    }
    matches_corner && neighbors_remain_8_connected(buf, x, y, c)
}

pub const MAX_UNIQUE_COLORS_FOR_CONTRAST: usize = 512;
pub const MAX_LOW_CONTRAST_PAIRS: usize = 256;
pub const MAX_LINT_DEFECTS_PER_KIND: usize = 4096;

/// Trace ordered 8-connected outer boundary contours via Moore-neighbor tracing
/// and detect single-pixel jaggy step breaks (`run == 1` flanked by `>= 2` runs
/// along monotonic horizontal or vertical segments).
fn detect_jaggies(buf: &PixelBuffer, clamped: Rect2i) -> Vec<[i32; 2]> {
    let w = clamped.w as usize;
    let h = clamped.h as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }

    // Local binary opacity grid inside clamped rect.
    let mut opaque = vec![false; w * h];
    let mut is_boundary = vec![false; w * h];
    for ly in 0..h {
        let cy = clamped.y + ly as i32;
        for lx in 0..w {
            let cx = clamped.x + lx as i32;
            let op = pixel_at(buf, cx, cy).a > 0;
            opaque[ly * w + lx] = op;
            if op {
                let adj_transparent = pixel_at(buf, cx, cy - 1).a == 0
                    || pixel_at(buf, cx, cy + 1).a == 0
                    || pixel_at(buf, cx - 1, cy).a == 0
                    || pixel_at(buf, cx + 1, cy).a == 0;
                is_boundary[ly * w + lx] = adj_transparent;
            }
        }
    }

    let is_opaque_local = |lx: i32, ly: i32| -> bool {
        if lx < 0 || ly < 0 || lx >= w as i32 || ly >= h as i32 {
            return false;
        }
        opaque[ly as usize * w + lx as usize]
    };

    // Clockwise Moore neighborhood offsets around a pixel:
    // 0:W, 1:NW, 2:N, 3:NE, 4:E, 5:SE, 6:S, 7:SW
    const CW: [(i32, i32); 8] = [
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
    ];

    let mut visited = vec![false; w * h];
    let mut flagged: HashSet<[i32; 2]> = HashSet::new();
    let max_steps = (w * h * 4).max(16);

    for sy in 0..h {
        for sx in 0..w {
            let idx = sy * w + sx;
            if !is_boundary[idx] || visited[idx] {
                continue;
            }

            // Pick a transparent cardinal neighbor as the initial Moore backtrack direction.
            let start_dir = [0usize, 2, 4, 6]
                .into_iter()
                .find(|&d| !is_opaque_local(sx as i32 + CW[d].0, sy as i32 + CW[d].1));
            let Some(init_back_dir) = start_dir else {
                visited[idx] = true;
                continue;
            };

            let mut contour: Vec<(i32, i32)> = Vec::new();
            let mut cx = sx as i32;
            let mut cy = sy as i32;
            let mut back_dir = init_back_dir;
            let mut closed = false;

            for _ in 0..max_steps {
                contour.push((cx, cy));
                visited[cy as usize * w + cx as usize] = true;

                // Search clockwise starting from the neighbor immediately after back_dir.
                let mut found = None;
                for step in 1..=8 {
                    let dir = (back_dir + step) % 8;
                    let nx = cx + CW[dir].0;
                    let ny = cy + CW[dir].1;
                    if is_opaque_local(nx, ny) {
                        // New backtrack points from (nx, ny) back to the last transparent pixel
                        // visited just before (nx, ny), which is (dir + 7) % 8 around (cx, cy).
                        let prev_dir = (dir + 7) % 8;
                        let bx = cx + CW[prev_dir].0;
                        let by = cy + CW[prev_dir].1;
                        let new_back_dir = CW
                            .iter()
                            .position(|&(ox, oy)| nx + ox == bx && ny + oy == by)
                            .unwrap_or((dir + 4) % 8);
                        found = Some((nx, ny, new_back_dir));
                        break;
                    }
                }

                let Some((nx, ny, new_back_dir)) = found else {
                    break;
                };
                if nx == sx as i32 && ny == sy as i32 && new_back_dir == init_back_dir {
                    closed = true;
                    break;
                }
                cx = nx;
                cy = ny;
                back_dir = new_back_dir;
            }

            if contour.len() >= 5 {
                analyze_contour_jaggies(&contour, closed, clamped, &mut flagged);
                if flagged.len() >= MAX_LINT_DEFECTS_PER_KIND {
                    break;
                }
            }
        }
        if flagged.len() >= MAX_LINT_DEFECTS_PER_KIND {
            break;
        }
    }

    let mut result: Vec<[i32; 2]> = flagged.into_iter().collect();
    result.sort_by_key(|p| (p[1], p[0]));
    result.truncate(MAX_LINT_DEFECTS_PER_KIND);
    result
}

#[derive(Clone, Copy, Debug)]
struct AxisRun {
    start_primary: i32,
    end_primary: i32,
    secondary: i32,
    len: usize,
    dir: i32, // +1 or -1 along primary axis (0 for single-pixel run)
    single_pt: (i32, i32),
}

fn analyze_contour_jaggies(
    contour: &[(i32, i32)],
    closed: bool,
    clamped: Rect2i,
    flagged: &mut HashSet<[i32; 2]>,
) {
    // Check both horizontal runs (primary = x, secondary = y) and vertical runs (primary = y, secondary = x).
    for horizontal in [true, false] {
        let mut runs: Vec<AxisRun> = Vec::new();
        let mut i = 0usize;
        while i < contour.len() {
            let (x0, y0) = contour[i];
            let (p0, s0) = if horizontal { (x0, y0) } else { (y0, x0) };
            let mut end_p = p0;
            let mut dir = 0i32;
            let mut len = 1usize;

            while i + 1 < contour.len() {
                let (nx, ny) = contour[i + 1];
                let (np, ns) = if horizontal { (nx, ny) } else { (ny, nx) };
                let dp = np - end_p;
                if ns == s0 && dp.abs() == 1 && (dir == 0 || dp == dir) {
                    dir = dp;
                    end_p = np;
                    len += 1;
                    i += 1;
                } else {
                    break;
                }
            }

            runs.push(AxisRun {
                start_primary: p0,
                end_primary: end_p,
                secondary: s0,
                len,
                dir,
                single_pt: (x0, y0),
            });
            i += 1;
        }

        // If closed contour and first & last run lie on the same secondary coordinate with compatible continuation, merge them.
        if closed && runs.len() >= 2 {
            let first = runs[0];
            let last = *runs.last().unwrap();
            let dp = first.start_primary - last.end_primary;
            if first.secondary == last.secondary
                && dp.abs() == 1
                && (last.dir == 0 || last.dir == dp)
                && (first.dir == 0 || first.dir == dp)
            {
                let merged = AxisRun {
                    start_primary: last.start_primary,
                    end_primary: first.end_primary,
                    secondary: first.secondary,
                    len: last.len + first.len,
                    dir: dp,
                    single_pt: last.single_pt,
                };
                runs.pop();
                runs[0] = merged;
            }
        }

        let n = runs.len();
        if n < 3 {
            continue;
        }

        let check_triplet = |a: AxisRun, b: AxisRun, c: AxisRun| -> bool {
            if b.len != 1 || a.len < 2 || c.len < 2 {
                return false;
            }
            // Monotonic step along secondary axis (each step is +/-1 in the same direction).
            let ds1 = b.secondary - a.secondary;
            let ds2 = c.secondary - b.secondary;
            if ds1.abs() != 1 || ds1 != ds2 {
                return false;
            }
            // Monotonic progression along primary axis: diagonal step (dp == +/-1) matching run directions.
            let dp1 = b.start_primary - a.end_primary;
            let dp2 = c.start_primary - b.end_primary;
            if dp1.abs() != 1 || dp1 != dp2 {
                return false;
            }
            if a.dir != dp1 || c.dir != dp2 {
                return false;
            }
            true
        };

        let limit = if closed { n } else { n - 2 };
        for idx in 0..limit {
            let a = runs[idx];
            let b = runs[(idx + 1) % n];
            let c = runs[(idx + 2) % n];
            if check_triplet(a, b, c) {
                if flagged.len() >= MAX_LINT_DEFECTS_PER_KIND {
                    return;
                }
                flagged.insert([clamped.x + b.single_pt.0, clamped.y + b.single_pt.1]);
            }
        }
    }
}

/// Count adjacent horizontal and vertical runs of length >= 3 with distinct opaque colors
/// sharing identical start and end coordinates.
fn count_banding_runs(buf: &PixelBuffer, clamped: Rect2i) -> usize {
    let w = clamped.w as usize;
    let h = clamped.h as usize;
    if w == 0 || h == 0 {
        return 0;
    }

    let mut total = 0usize;

    // Horizontal runs per row.
    let mut prev_row: Vec<(usize, usize, u32)> = Vec::new();
    let mut cur_row: Vec<(usize, usize, u32)> = Vec::new();
    for ly in 0..h {
        cur_row.clear();
        let cy = clamped.y + ly as i32;
        let mut lx = 0usize;
        while lx < w {
            let c = pixel_at(buf, clamped.x + lx as i32, cy);
            if c.a == 0 {
                lx += 1;
                continue;
            }
            let packed = c.to_packed();
            let start = lx;
            lx += 1;
            while lx < w && pixel_at(buf, clamped.x + lx as i32, cy).to_packed() == packed {
                lx += 1;
            }
            if lx - start >= 3 {
                cur_row.push((start, lx, packed));
            }
        }
        if ly > 0 {
            total += count_matching_runs(&prev_row, &cur_row);
        }
        std::mem::swap(&mut prev_row, &mut cur_row);
    }

    // Vertical runs per column.
    let mut prev_col: Vec<(usize, usize, u32)> = Vec::new();
    let mut cur_col: Vec<(usize, usize, u32)> = Vec::new();
    for lx in 0..w {
        cur_col.clear();
        let cx = clamped.x + lx as i32;
        let mut ly = 0usize;
        while ly < h {
            let c = pixel_at(buf, cx, clamped.y + ly as i32);
            if c.a == 0 {
                ly += 1;
                continue;
            }
            let packed = c.to_packed();
            let start = ly;
            ly += 1;
            while ly < h && pixel_at(buf, cx, clamped.y + ly as i32).to_packed() == packed {
                ly += 1;
            }
            if ly - start >= 3 {
                cur_col.push((start, ly, packed));
            }
        }
        if lx > 0 {
            total += count_matching_runs(&prev_col, &cur_col);
        }
        std::mem::swap(&mut prev_col, &mut cur_col);
    }

    total
}

fn count_matching_runs(a: &[(usize, usize, u32)], b: &[(usize, usize, u32)]) -> usize {
    let mut i = 0usize;
    let mut j = 0usize;
    let mut matches = 0usize;
    while i < a.len() && j < b.len() {
        let (sa, ea, ca) = a[i];
        let (sb, eb, cb) = b[j];
        if sa == sb {
            if ea == eb && ca != cb {
                matches += 1;
            }
            i += 1;
            j += 1;
        } else if sa < sb {
            i += 1;
        } else {
            j += 1;
        }
    }
    matches
}

/// Evaluate pillow-shading correlation and directional lightness asymmetry.
fn detect_pillow_shading(
    buf: &PixelBuffer,
    clamped: Rect2i,
    opaque_pixels: usize,
    unique_colors: usize,
) -> (bool, f32) {
    if unique_colors < 3 || opaque_pixels < 25 {
        return (false, 0.0);
    }

    let w = clamped.w as usize;
    let h = clamped.h as usize;
    let pw = w + 2;
    let ph = h + 2;
    const INF: u32 = u32::MAX / 4;
    let mut dist = vec![INF; pw * ph];

    for py in 0..ph {
        let cy = clamped.y + py as i32 - 1;
        for px in 0..pw {
            let cx = clamped.x + px as i32 - 1;
            if pixel_at(buf, cx, cy).a == 0 {
                dist[py * pw + px] = 0;
            }
        }
    }

    // 3-4 Chamfer forward pass.
    for py in 1..=h {
        for px in 1..=w {
            let idx = py * pw + px;
            let mut d = dist[idx];
            if d == 0 {
                continue;
            }
            d = d.min(dist[(py - 1) * pw + px].saturating_add(3));
            d = d.min(dist[py * pw + (px - 1)].saturating_add(3));
            d = d.min(dist[(py - 1) * pw + (px - 1)].saturating_add(4));
            d = d.min(dist[(py - 1) * pw + (px + 1)].saturating_add(4));
            dist[idx] = d;
        }
    }

    // 3-4 Chamfer backward pass.
    for py in (1..=h).rev() {
        for px in (1..=w).rev() {
            let idx = py * pw + px;
            let mut d = dist[idx];
            if d == 0 {
                continue;
            }
            d = d.min(dist[(py + 1) * pw + px].saturating_add(3));
            d = d.min(dist[py * pw + (px + 1)].saturating_add(3));
            d = d.min(dist[(py + 1) * pw + (px + 1)].saturating_add(4));
            d = d.min(dist[(py + 1) * pw + (px - 1)].saturating_add(4));
            dist[idx] = d;
        }
    }

    let mut samples: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(opaque_pixels);
    let mut sum_l = 0.0f64;
    let mut sum_d = 0.0f64;
    let mut sum_x = 0.0f64;
    let mut sum_y = 0.0f64;

    for ly in 0..h {
        let cy = clamped.y + ly as i32;
        for lx in 0..w {
            let cx = clamped.x + lx as i32;
            let c = pixel_at(buf, cx, cy);
            if c.a == 0 {
                continue;
            }
            let l = color_to_oklab(c)[0];
            let d = dist[(ly + 1) * pw + (lx + 1)] as f32 / 3.0;
            samples.push((l, d, lx as f32, ly as f32));
            sum_l += l as f64;
            sum_d += d as f64;
            sum_x += lx as f64;
            sum_y += ly as f64;
        }
    }

    let n = samples.len() as f64;
    if n < 25.0 {
        return (false, 0.0);
    }

    let mean_l = sum_l / n;
    let mean_d = sum_d / n;
    let cx = (sum_x / n) as f32;
    let cy = (sum_y / n) as f32;

    let mut cov = 0.0f64;
    let mut var_l = 0.0f64;
    let mut var_d = 0.0f64;

    let mut left_sum = 0.0f64;
    let mut left_cnt = 0usize;
    let mut right_sum = 0.0f64;
    let mut right_cnt = 0usize;
    let mut top_sum = 0.0f64;
    let mut top_cnt = 0usize;
    let mut bot_sum = 0.0f64;
    let mut bot_cnt = 0usize;

    for &(l, d, x, y) in &samples {
        let dl = l as f64 - mean_l;
        let dd = d as f64 - mean_d;
        cov += dl * dd;
        var_l += dl * dl;
        var_d += dd * dd;

        if x < cx {
            left_sum += l as f64;
            left_cnt += 1;
        } else if x > cx {
            right_sum += l as f64;
            right_cnt += 1;
        }
        if y < cy {
            top_sum += l as f64;
            top_cnt += 1;
        } else if y > cy {
            bot_sum += l as f64;
            bot_cnt += 1;
        }
    }

    let corr = if var_l > 1e-12 && var_d > 1e-12 {
        (cov / (var_l * var_d).sqrt()).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    };

    let dx_asym = if left_cnt > 0 && right_cnt > 0 {
        ((left_sum / left_cnt as f64) - (right_sum / right_cnt as f64)).abs() as f32
    } else {
        0.0
    };
    let dy_asym = if top_cnt > 0 && bot_cnt > 0 {
        ((top_sum / top_cnt as f64) - (bot_sum / bot_cnt as f64)).abs() as f32
    } else {
        0.0
    };
    let directional_asymmetry = dx_asym.hypot(dy_asym);

    let score = corr.max(0.0);
    let warning = corr > 0.72 && directional_asymmetry < 0.12;
    (warning, score)
}

/// Run all pixel-art lint checks over `rect` in `buf`.
pub fn lint_region(buf: &PixelBuffer, rect: Rect2i, opts: &LintOptions) -> LintReport {
    let clamped = clamp_to_canvas(buf, rect);
    if clamped.is_empty() {
        return LintReport {
            rect: [clamped.x, clamped.y, 0, 0],
            opaque_pixels: 0,
            unique_colors: 0,
            exterior_orphans: Vec::new(),
            isolated_detail_pixels: Vec::new(),
            pinholes: Vec::new(),
            doubles: Vec::new(),
            jaggies: Vec::new(),
            banding_runs: 0,
            pillow_shading_warning: false,
            pillow_shading_score: 0.0,
            palette_leaks: Vec::new(),
            low_contrast_pairs: Vec::new(),
            border_clipping: BorderClipping {
                top: 0,
                bottom: 0,
                left: 0,
                right: 0,
            },
        };
    }

    let allowed_set: Option<HashSet<u32>> = opts
        .allowed_palette
        .as_ref()
        .map(|pal| pal.iter().map(|c| c.to_packed()).collect());

    let mut opaque_pixels = 0usize;
    let mut color_set: HashSet<u32> = HashSet::new();
    let mut unique_color_list: Vec<Color> = Vec::new();
    let mut exterior_orphans = Vec::new();
    let mut isolated_detail_pixels = Vec::new();
    let mut pinholes = Vec::new();
    let mut doubles = Vec::new();
    let mut palette_leaks = Vec::new();
    let mut border_clipping = BorderClipping {
        top: 0,
        bottom: 0,
        left: 0,
        right: 0,
    };

    let x_min = clamped.x;
    let x_max = clamped.right() - 1;
    let y_min = clamped.y;
    let y_max = clamped.bottom() - 1;

    for y in clamped.y..clamped.bottom() {
        for x in clamped.x..clamped.right() {
            let c = pixel_at(buf, x, y);
            if c.a == 0 {
                // Pinhole: transparent pixel with all 4 cardinal neighbors opaque.
                if pinholes.len() < MAX_LINT_DEFECTS_PER_KIND
                    && pixel_at(buf, x, y - 1).a > 0
                    && pixel_at(buf, x, y + 1).a > 0
                    && pixel_at(buf, x - 1, y).a > 0
                    && pixel_at(buf, x + 1, y).a > 0
                {
                    pinholes.push([x, y]);
                }
                continue;
            }

            opaque_pixels += 1;
            let packed = c.to_packed();
            if color_set.insert(packed) {
                unique_color_list.push(c);
            }

            if y == y_min {
                border_clipping.top += 1;
            }
            if y == y_max {
                border_clipping.bottom += 1;
            }
            if x == x_min {
                border_clipping.left += 1;
            }
            if x == x_max {
                border_clipping.right += 1;
            }

            if let Some(ref allowed) = allowed_set {
                if palette_leaks.len() < MAX_LINT_DEFECTS_PER_KIND && !allowed.contains(&packed) {
                    palette_leaks.push([x, y]);
                }
            }

            let mut opaque_nbrs = 0usize;
            let mut same_color_nbrs = 0usize;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let n = pixel_at(buf, x + dx, y + dy);
                    if n.a > 0 {
                        opaque_nbrs += 1;
                        if n == c {
                            same_color_nbrs += 1;
                        }
                    }
                }
            }

            if opaque_nbrs == 0 {
                if exterior_orphans.len() < MAX_LINT_DEFECTS_PER_KIND {
                    exterior_orphans.push([x, y]);
                }
            } else if same_color_nbrs == 0
                && isolated_detail_pixels.len() < MAX_LINT_DEFECTS_PER_KIND
            {
                isolated_detail_pixels.push([x, y]);
            }

            if doubles.len() < MAX_LINT_DEFECTS_PER_KIND && is_l_corner_double(buf, x, y, c) {
                doubles.push([x, y]);
            }
        }
    }

    let jaggies = detect_jaggies(buf, clamped);
    let banding_runs = count_banding_runs(buf, clamped);
    let (pillow_shading_warning, pillow_shading_score) =
        detect_pillow_shading(buf, clamped, opaque_pixels, unique_color_list.len());

    // Low-contrast color pairs (bounded O(U^2) over at most MAX_UNIQUE_COLORS_FOR_CONTRAST colors).
    unique_color_list.sort_by_key(|c| c.to_packed());
    let raw_threshold =
        if !opts.low_contrast_threshold.is_finite() || opts.low_contrast_threshold <= 0.0 {
            0.03
        } else {
            opts.low_contrast_threshold
        };
    let threshold = raw_threshold.clamp(0.0001, 0.25);
    let compare_colors =
        &unique_color_list[..unique_color_list.len().min(MAX_UNIQUE_COLORS_FOR_CONTRAST)];
    let mut low_contrast_pairs = Vec::with_capacity(MAX_LOW_CONTRAST_PAIRS);
    let mut worst_kept = threshold;
    for i in 0..compare_colors.len() {
        for j in (i + 1)..compare_colors.len() {
            let ca = compare_colors[i];
            let cb = compare_colors[j];
            let d = oklab_distance(ca, cb);
            if d < worst_kept
                || (low_contrast_pairs.len() < MAX_LOW_CONTRAST_PAIRS && d < threshold)
            {
                low_contrast_pairs.push(LowContrastPair {
                    color_a: [ca.r, ca.g, ca.b, ca.a],
                    color_b: [cb.r, cb.g, cb.b, cb.a],
                    oklab_distance: d,
                });
                if low_contrast_pairs.len() >= MAX_LOW_CONTRAST_PAIRS * 2 {
                    low_contrast_pairs
                        .sort_by(|a, b| a.oklab_distance.total_cmp(&b.oklab_distance));
                    low_contrast_pairs.truncate(MAX_LOW_CONTRAST_PAIRS);
                    worst_kept = low_contrast_pairs
                        .last()
                        .map(|p| p.oklab_distance)
                        .unwrap_or(threshold);
                }
            }
        }
    }
    low_contrast_pairs.sort_by(|a, b| a.oklab_distance.total_cmp(&b.oklab_distance));
    low_contrast_pairs.truncate(MAX_LOW_CONTRAST_PAIRS);

    LintReport {
        rect: [clamped.x, clamped.y, clamped.w, clamped.h],
        opaque_pixels,
        unique_colors: unique_color_list.len(),
        exterior_orphans,
        isolated_detail_pixels,
        pinholes,
        doubles,
        jaggies,
        banding_runs,
        pillow_shading_warning,
        pillow_shading_score,
        palette_leaks,
        low_contrast_pairs,
        border_clipping,
    }
}

/// Pick the majority color among the 4 cardinal neighbors of `(x, y)`.
fn majority_cardinal_color(buf: &PixelBuffer, x: i32, y: i32) -> Color {
    let neighbors = [
        pixel_at(buf, x, y - 1),
        pixel_at(buf, x, y + 1),
        pixel_at(buf, x - 1, y),
        pixel_at(buf, x + 1, y),
    ];
    let mut counts: HashMap<u32, (usize, Color)> = HashMap::with_capacity(4);
    for c in neighbors {
        if c.a > 0 {
            let entry = counts.entry(c.to_packed()).or_insert((0, c));
            entry.0 += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|(pa, (ca, _)), (pb, (cb, _))| ca.cmp(cb).then_with(|| pb.cmp(pa)))
        .map(|(_, (_, c))| c)
        .unwrap_or(Color::TRANSPARENT)
}

/// Conservatively clean pinholes, exterior orphans, L-corner outline doubles, and
/// optional palette leaks in `rect`. Never deletes `isolated_detail_pixels`, and
/// re-verifies local 8-connectivity before removing each double.
pub fn autofix_region(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    opts: &AutoFixOptions,
) -> AutoFixSummary {
    let clamped = clamp_to_canvas(buf, rect);
    let mut summary = AutoFixSummary {
        pinholes_filled: 0,
        exterior_orphans_removed: 0,
        doubles_trimmed: 0,
        palette_pixels_snapped: 0,
    };
    if clamped.is_empty() {
        return summary;
    }

    // 1. Fill pinholes with majority cardinal neighbor color.
    if opts.fill_pinholes {
        let mut to_fill: Vec<(usize, usize, Color)> = Vec::new();
        for y in clamped.y..clamped.bottom() {
            for x in clamped.x..clamped.right() {
                if pixel_at(buf, x, y).a == 0
                    && pixel_at(buf, x, y - 1).a > 0
                    && pixel_at(buf, x, y + 1).a > 0
                    && pixel_at(buf, x - 1, y).a > 0
                    && pixel_at(buf, x + 1, y).a > 0
                {
                    let fill_c = majority_cardinal_color(buf, x, y);
                    if fill_c.a > 0 {
                        to_fill.push((x as usize, y as usize, fill_c));
                    }
                }
            }
        }
        for (ux, uy, c) in to_fill {
            if buf.set_pixel(ux, uy, c) {
                summary.pinholes_filled += 1;
            }
        }
    }

    // 2. Remove exterior orphans (0 opaque 8-neighbors). Interior isolated detail pixels are untouched.
    if opts.remove_exterior_orphans {
        let mut to_remove: Vec<(usize, usize)> = Vec::new();
        for y in clamped.y..clamped.bottom() {
            for x in clamped.x..clamped.right() {
                if pixel_at(buf, x, y).a == 0 {
                    continue;
                }
                let mut has_opaque_nbr = false;
                'nbr: for dy in -1..=1 {
                    for dx in -1..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        if pixel_at(buf, x + dx, y + dy).a > 0 {
                            has_opaque_nbr = true;
                            break 'nbr;
                        }
                    }
                }
                if !has_opaque_nbr {
                    to_remove.push((x as usize, y as usize));
                }
            }
        }
        for (ux, uy) in to_remove {
            if buf.set_pixel(ux, uy, Color::TRANSPARENT) {
                summary.exterior_orphans_removed += 1;
            }
        }
    }

    // 3. Trim L-corner doubles sequentially, re-verifying local 8-connectivity before each removal.
    if opts.trim_outline_doubles {
        let mut queue: VecDeque<(i32, i32)> = VecDeque::new();
        for y in clamped.y..clamped.bottom() {
            for x in clamped.x..clamped.right() {
                let c = pixel_at(buf, x, y);
                if is_l_corner_double(buf, x, y, c) {
                    queue.push_back((x, y));
                }
            }
        }
        while let Some((x, y)) = queue.pop_front() {
            let c = pixel_at(buf, x, y);
            let touches_transparent = pixel_at(buf, x - 1, y).a == 0
                || pixel_at(buf, x + 1, y).a == 0
                || pixel_at(buf, x, y - 1).a == 0
                || pixel_at(buf, x, y + 1).a == 0;
            if touches_transparent && is_l_corner_double(buf, x, y, c) {
                if buf.set_pixel(x as usize, y as usize, Color::TRANSPARENT) {
                    summary.doubles_trimmed += 1;
                }
            }
        }
    }

    // 4. Snap off-palette opaque pixels to nearest OKLab palette entry.
    if let Some(ref pal) = opts.snap_to_palette {
        if !pal.is_empty() {
            let pal_set: HashSet<u32> = pal.iter().map(|c| c.to_packed()).collect();
            for y in clamped.y..clamped.bottom() {
                for x in clamped.x..clamped.right() {
                    let c = pixel_at(buf, x, y);
                    if c.a > 0 && !pal_set.contains(&c.to_packed()) {
                        let snapped = nearest_palette_color(c, pal);
                        if snapped != c && buf.set_pixel(x as usize, y as usize, snapped) {
                            summary.palette_pixels_snapped += 1;
                        }
                    }
                }
            }
        }
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_autofixes_pinholes_orphans_doubles_and_palette_leaks() {
        let mut buf = PixelBuffer::new(16, 16);
        let dark = Color::rgb(20, 20, 40);
        let fill = Color::rgb(120, 160, 200);
        let glint = Color::rgb(255, 255, 255);
        let leak = Color::rgb(123, 158, 198); // slightly off-palette

        // 5x5 filled block at (2..7, 2..7) with a pinhole at (4, 4) and 1px eye glint at (5, 3).
        for y in 2..7 {
            for x in 2..7 {
                buf.set_pixel(x, y, fill);
            }
        }
        buf.set_pixel(4, 4, Color::TRANSPARENT); // pinhole
        buf.set_pixel(5, 3, glint); // isolated interior detail (eye glint)
        buf.set_pixel(3, 5, leak); // off-palette pixel

        // Exterior orphan at (14, 14).
        buf.set_pixel(14, 14, dark);

        // Diagonal outline with an L-corner double at (10, 10).
        // (10, 9), (10, 10), (11, 10) -> (10, 10) is a double.
        buf.set_pixel(10, 9, dark);
        buf.set_pixel(10, 10, dark);
        buf.set_pixel(11, 10, dark);

        let rect = Rect2i::new(0, 0, 16, 16);
        let palette = vec![dark, fill, glint];
        let report = lint_region(
            &buf,
            rect,
            &LintOptions {
                allowed_palette: Some(palette.clone()),
                low_contrast_threshold: 0.03,
            },
        );

        assert_eq!(report.pinholes, vec![[4, 4]]);
        assert_eq!(report.exterior_orphans, vec![[14, 14]]);
        assert_eq!(report.isolated_detail_pixels, vec![[5, 3], [3, 5]]);
        assert_eq!(report.doubles, vec![[10, 10]]);
        assert_eq!(report.palette_leaks, vec![[3, 5]]);
        assert!(!report.low_contrast_pairs.is_empty());

        let summary = autofix_region(
            &mut buf,
            rect,
            &AutoFixOptions {
                fill_pinholes: true,
                remove_exterior_orphans: true,
                trim_outline_doubles: true,
                snap_to_palette: Some(palette.clone()),
            },
        );

        assert_eq!(summary.pinholes_filled, 1);
        assert_eq!(summary.exterior_orphans_removed, 1);
        assert_eq!(summary.doubles_trimmed, 1);
        assert_eq!(summary.palette_pixels_snapped, 1);

        // Eye glint MUST be preserved!
        assert_eq!(buf.get_pixel(5, 3), Some(glint));
        // Pinhole filled with surrounding fill color.
        assert_eq!(buf.get_pixel(4, 4), Some(fill));
        // Orphan removed.
        assert_eq!(buf.get_pixel(14, 14), Some(Color::TRANSPARENT));
        // Double trimmed while keeping (10,9) and (11,10) intact.
        assert_eq!(buf.get_pixel(10, 10), Some(Color::TRANSPARENT));
        assert_eq!(buf.get_pixel(10, 9), Some(dark));
        assert_eq!(buf.get_pixel(11, 10), Some(dark));
        // Leak snapped to fill.
        assert_eq!(buf.get_pixel(3, 5), Some(fill));

        let after = lint_region(
            &buf,
            rect,
            &LintOptions {
                allowed_palette: Some(palette),
                low_contrast_threshold: 0.03,
            },
        );
        assert!(after.pinholes.is_empty());
        assert!(after.exterior_orphans.is_empty());
        assert!(after.doubles.is_empty());
        assert!(after.palette_leaks.is_empty());
    }

    #[test]
    fn detects_jaggies_and_banding_without_false_positives_on_rectangles() {
        // Clean solid rectangle: 0 jaggies, 0 banding.
        let mut clean = PixelBuffer::new(16, 16);
        let c1 = Color::rgb(60, 80, 120);
        for y in 3..12 {
            for x in 3..12 {
                clean.set_pixel(x, y, c1);
            }
        }
        let clean_rep = lint_region(&clean, Rect2i::new(0, 0, 16, 16), &LintOptions::default());
        assert!(clean_rep.jaggies.is_empty());
        assert_eq!(clean_rep.banding_runs, 0);

        // Jaggy slope: top edge runs of length 3, 1, 3.
        let mut jaggy = PixelBuffer::new(16, 16);
        for x in 1..=10 {
            for y in 6..=10 {
                jaggy.set_pixel(x, y, c1);
            }
        }
        // Row y=5: x=1..=10
        for x in 1..=10 {
            jaggy.set_pixel(x, 5, c1);
        }
        // Row y=4: x=4..=10 -> leaves (1,5),(2,5),(3,5) [len 3] and (4,4) [len 1]
        for x in 4..=10 {
            jaggy.set_pixel(x, 4, c1);
        }
        // Row y=3: x=5..=10 -> leaves (5,3)..(7,3) [len >= 2]
        for x in 5..=10 {
            jaggy.set_pixel(x, 3, c1);
        }
        let jaggy_rep = lint_region(&jaggy, Rect2i::new(0, 0, 16, 16), &LintOptions::default());
        assert!(
            jaggy_rep.jaggies.contains(&[4, 4]),
            "expected jaggy at [4, 4], got {:?}",
            jaggy_rep.jaggies
        );

        // Banding: two adjacent horizontal runs of length 4 with identical start/end and distinct colors.
        let mut band = PixelBuffer::new(16, 16);
        let c2 = Color::rgb(140, 180, 220);
        for x in 4..8 {
            band.set_pixel(x, 4, c1);
            band.set_pixel(x, 5, c2);
        }
        let band_rep = lint_region(&band, Rect2i::new(0, 0, 16, 16), &LintOptions::default());
        assert!(band_rep.banding_runs >= 1);
    }

    #[test]
    fn pillow_shading_warns_for_concentric_and_passes_for_directional() {
        let ramp = [
            Color::rgb(25, 25, 35),
            Color::rgb(70, 75, 95),
            Color::rgb(140, 150, 175),
            Color::rgb(225, 230, 240),
        ];

        // Concentric pillow-shaded 12x12 square.
        let mut pillow = PixelBuffer::new(16, 16);
        for y in 2..14 {
            for x in 2..14 {
                let d_edge = (x - 2).min(13 - x).min(y - 2).min(13 - y);
                let idx = (d_edge as usize).min(ramp.len() - 1);
                pillow.set_pixel(x, y, ramp[idx]);
            }
        }
        let p_rep = lint_region(&pillow, Rect2i::new(0, 0, 16, 16), &LintOptions::default());
        assert!(
            p_rep.pillow_shading_warning,
            "expected pillow shading warning, score={}",
            p_rep.pillow_shading_score
        );
        assert!(p_rep.pillow_shading_score > 0.72);

        // Directionally lit 12x12 square (bright top-left, dark bottom-right).
        let mut dir = PixelBuffer::new(16, 16);
        for y in 2..14 {
            for x in 2..14 {
                let t = ((x - 2) + (y - 2)) as f32 / 22.0;
                let idx = ((1.0 - t) * (ramp.len() - 1) as f32).round() as usize;
                dir.set_pixel(x, y, ramp[idx.min(ramp.len() - 1)]);
            }
        }
        let d_rep = lint_region(&dir, Rect2i::new(0, 0, 16, 16), &LintOptions::default());
        assert!(
            !d_rep.pillow_shading_warning,
            "directional lighting should not trigger pillow shading warning"
        );
    }

    #[test]
    fn border_clipping_counts_opaque_edge_pixels() {
        let mut buf = PixelBuffer::new(8, 8);
        let c = Color::WHITE;
        buf.set_pixel(0, 0, c);
        buf.set_pixel(3, 0, c);
        buf.set_pixel(7, 7, c);
        let rep = lint_region(&buf, Rect2i::new(0, 0, 8, 8), &LintOptions::default());
        assert_eq!(rep.border_clipping.top, 2);
        assert_eq!(rep.border_clipping.left, 1);
        assert_eq!(rep.border_clipping.bottom, 1);
        assert_eq!(rep.border_clipping.right, 1);
    }

    #[test]
    fn lint_caps_low_contrast_pairs_and_defects_on_gradient() {
        // 64x64 = 4096 unique subtle gradient colors, exceeding MAX_UNIQUE_COLORS_FOR_CONTRAST (512).
        let mut buf = PixelBuffer::new(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                let idx = y * 64 + x;
                let r = ((idx >> 8) & 0xF) as u8 * 16;
                let g = ((idx >> 4) & 0xF) as u8 * 16;
                let b = (idx & 0xF) as u8 * 16;
                buf.set_pixel(x, y, Color::rgb(r, g, b));
            }
        }
        let opts = LintOptions {
            allowed_palette: None,
            low_contrast_threshold: 10.0,
        };
        let rep = lint_region(&buf, Rect2i::new(0, 0, 64, 64), &opts);
        assert_eq!(rep.unique_colors, 4096);
        assert!(rep.low_contrast_pairs.len() <= MAX_LOW_CONTRAST_PAIRS);
        assert_eq!(rep.low_contrast_pairs.len(), MAX_LOW_CONTRAST_PAIRS);
        for p in &rep.low_contrast_pairs {
            assert!(p.oklab_distance < 0.25);
        }

        // Verify per-defect cap on checkerboard pinholes (> 4096).
        let mut hole_buf = PixelBuffer::new(160, 160);
        for y in 0..160 {
            for x in 0..160 {
                if (x + y) % 2 == 0 {
                    hole_buf.set_pixel(x, y, Color::WHITE);
                }
            }
        }
        let hole_rep = lint_region(&hole_buf, Rect2i::new(0, 0, 160, 160), &LintOptions::default());
        assert!(hole_rep.pinholes.len() <= MAX_LINT_DEFECTS_PER_KIND);
        assert_eq!(hole_rep.pinholes.len(), MAX_LINT_DEFECTS_PER_KIND);
    }
}
