//! Pixel-art constructive geometry primitives: pixel-perfect polylines and splines,
//! tapered capsules, limb chains, 2D SDF boolean CSG, cylindrical texture wrapping,
//! and foreshortening-aware mirror symmetry.
//!
//! Pure core module: crisp pixel output obeying `EditConstraints`, no anti-aliasing fringe.

use std::f32::consts::PI;

use serde::{Deserialize, Serialize};

use crate::core::assist::constraints::EditConstraints;
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;

#[inline]
fn clamp_rect(buf: &PixelBuffer, rect: Rect2i) -> Rect2i {
    let canvas = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    rect.intersection(canvas)
}

/// Strip redundant L-corners ("doubles") from a 1px polyline while preserving
/// endpoints and 8-connectivity.
pub fn pixel_perfect_filter(points: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut dedup: Vec<(i32, i32)> = Vec::with_capacity(points.len());
    for &p in points {
        if dedup.last().copied() != Some(p) {
            dedup.push(p);
        }
    }
    if dedup.len() <= 2 {
        return dedup;
    }

    let mut out: Vec<(i32, i32)> = Vec::with_capacity(dedup.len());
    out.push(dedup[0]);
    for i in 1..(dedup.len() - 1) {
        let prev = *out.last().unwrap();
        let curr = dedup[i];
        let next = dedup[i + 1];

        let prev_curr_4 = (prev.0 - curr.0).abs() + (prev.1 - curr.1).abs() == 1;
        let curr_next_4 = (curr.0 - next.0).abs() + (curr.1 - next.1).abs() == 1;
        let prev_next_diag = (prev.0 - next.0).abs() == 1 && (prev.1 - next.1).abs() == 1;

        if prev_curr_4 && curr_next_4 && prev_next_diag {
            continue;
        }
        out.push(curr);
    }
    out.push(dedup[dedup.len() - 1]);
    out
}

/// Maximum number of grid points returned by `bresenham_points` after clipping
/// to the safe coordinate domain `[-16_384, 16_384]`.
pub const MAX_PRIMITIVE_LINE_POINTS: usize = 32_769;
const PRIMITIVE_COORD_MIN: i64 = -16_384;
const PRIMITIVE_COORD_MAX: i64 = 16_384;

/// Liang-Barsky clip of a 2D line segment to an axis-aligned rectangle in `f64`.
fn clip_line_to_rect_f64(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
) -> Option<((f64, f64), (f64, f64))> {
    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
        return None;
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [
        (-dx, x0 - min_x),
        (dx, max_x - x0),
        (-dy, y0 - min_y),
        (dy, max_y - y0),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    Some(((x0 + t0 * dx, y0 + t0 * dy), (x0 + t1 * dx, y0 + t1 * dy)))
}

/// Generate all integer grid points along the segment from `(x0, y0)` to `(x1, y1)`
/// inclusive using Bresenham's line algorithm, clipped to `[-16_384, 16_384]`.
pub fn bresenham_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
    let (x0i, y0i, x1i, y1i) = (x0 as i64, y0 as i64, x1 as i64, y1 as i64);
    let in_domain = (PRIMITIVE_COORD_MIN..=PRIMITIVE_COORD_MAX).contains(&x0i)
        && (PRIMITIVE_COORD_MIN..=PRIMITIVE_COORD_MAX).contains(&y0i)
        && (PRIMITIVE_COORD_MIN..=PRIMITIVE_COORD_MAX).contains(&x1i)
        && (PRIMITIVE_COORD_MIN..=PRIMITIVE_COORD_MAX).contains(&y1i);

    let (mut x, mut y, tx, ty) = if in_domain {
        (x0i, y0i, x1i, y1i)
    } else {
        let min_f = PRIMITIVE_COORD_MIN as f64;
        let max_f = PRIMITIVE_COORD_MAX as f64;
        let Some(((cx0, cy0), (cx1, cy1))) =
            clip_line_to_rect_f64(x0i as f64, y0i as f64, x1i as f64, y1i as f64, min_f, min_f, max_f, max_f)
        else {
            return Vec::new();
        };
        (
            cx0.round().clamp(min_f, max_f) as i64,
            cy0.round().clamp(min_f, max_f) as i64,
            cx1.round().clamp(min_f, max_f) as i64,
            cy1.round().clamp(min_f, max_f) as i64,
        )
    };

    let dx = (tx - x).abs();
    let dy = -(ty - y).abs();
    let sx = if x < tx { 1 } else { -1 };
    let sy = if y < ty { 1 } else { -1 };
    let mut err = dx + dy;

    let capacity = ((dx.max(-dy) + 1) as usize).min(MAX_PRIMITIVE_LINE_POINTS);
    let mut pts = Vec::with_capacity(capacity);
    loop {
        if pts.len() >= MAX_PRIMITIVE_LINE_POINTS {
            break;
        }
        pts.push((x as i32, y as i32));
        if x == tx && y == ty {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            if x == tx {
                break;
            }
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            if y == ty {
                break;
            }
            err += dx;
            y += sy;
        }
    }
    pts
}

#[inline]
fn catmull_rom(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), t: f32) -> (f32, f32) {
    let t2 = t * t;
    let t3 = t2 * t;
    let x = 0.5
        * ((2.0 * p1.0)
            + (-p0.0 + p2.0) * t
            + (2.0 * p0.0 - 5.0 * p1.0 + 4.0 * p2.0 - p3.0) * t2
            + (-p0.0 + 3.0 * p1.0 - 3.0 * p2.0 + p3.0) * t3);
    let y = 0.5
        * ((2.0 * p1.1)
            + (-p0.1 + p2.1) * t
            + (2.0 * p0.1 - 5.0 * p1.1 + 4.0 * p2.1 - p3.1) * t2
            + (-p0.1 + 3.0 * p1.1 - 3.0 * p2.1 + p3.1) * t3);
    (x, y)
}

fn sample_catmull_rom(control_points: &[(f32, f32)], closed: bool) -> Vec<(f32, f32)> {
    if control_points
        .iter()
        .any(|&(x, y)| !x.is_finite() || !y.is_finite())
    {
        return Vec::new();
    }
    let n = control_points.len();
    if n <= 1 {
        return control_points.to_vec();
    }
    if n == 2 {
        let mut pts = Vec::new();
        let (p1, p2) = (control_points[0], control_points[1]);
        let dist = (p2.0 as f64 - p1.0 as f64)
            .hypot(p2.1 as f64 - p1.1 as f64)
            .clamp(0.0, 128.0);
        let steps = ((dist.ceil() as usize) * 2).clamp(4, 256);
        for s in 0..=steps {
            let t = s as f32 / steps as f32;
            let pt = (p1.0 + (p2.0 - p1.0) * t, p1.1 + (p2.1 - p1.1) * t);
            if !pt.0.is_finite() || !pt.1.is_finite() {
                return Vec::new();
            }
            pts.push(pt);
        }
        return pts;
    }

    let seg_count = if closed { n } else { n - 1 };
    let mut out = Vec::new();
    for i in 0..seg_count {
        let (p0, p1, p2, p3) = if closed {
            (
                control_points[(i + n - 1) % n],
                control_points[i],
                control_points[(i + 1) % n],
                control_points[(i + 2) % n],
            )
        } else {
            (
                control_points[i.saturating_sub(1)],
                control_points[i],
                control_points[i + 1],
                control_points[(i + 2).min(n - 1)],
            )
        };
        let dist = (p2.0 as f64 - p1.0 as f64)
            .hypot(p2.1 as f64 - p1.1 as f64)
            .clamp(0.0, 128.0);
        let steps = ((dist.ceil() as usize) * 2).clamp(8, 256);
        let start = if i == 0 { 0 } else { 1 };
        for s in start..=steps {
            let t = s as f32 / steps as f32;
            let pt = catmull_rom(p0, p1, p2, p3, t);
            if !pt.0.is_finite() || !pt.1.is_finite() {
                return Vec::new();
            }
            out.push(pt);
        }
    }
    out
}

fn scanline_fill_polygon(
    buf: &mut PixelBuffer,
    clamped: Rect2i,
    poly: &[(f32, f32)],
    color: Color,
    constraints: &EditConstraints,
) -> usize {
    let n = poly.len();
    if n < 3 {
        return 0;
    }

    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(_, py) in poly {
        if py < min_y {
            min_y = py;
        }
        if py > max_y {
            max_y = py;
        }
    }

    let y_start = (min_y.floor() as i32).max(clamped.y);
    let y_end = (max_y.ceil() as i32).min(clamped.bottom() - 1);
    if y_start > y_end {
        return 0;
    }

    let mut xs: Vec<f32> = Vec::new();
    let mut written = 0usize;

    for y in y_start..=y_end {
        let sy = y as f32 + 0.5;
        xs.clear();
        for i in 0..n {
            let (x0, y0) = poly[i];
            let (x1, y1) = poly[(i + 1) % n];
            if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                let t = (sy - y0) / (y1 - y0);
                xs.push(x0 + t * (x1 - x0));
            }
        }
        if xs.len() < 2 {
            continue;
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        let mut idx = 0;
        while idx + 1 < xs.len() {
            let x_lo = ((xs[idx] - 0.5).ceil() as i32).max(clamped.x);
            let x_hi = ((xs[idx + 1] - 0.5).floor() as i32).min(clamped.right() - 1);
            for x in x_lo..=x_hi {
                if constraints.apply_pixel(buf, x, y, color, clamped) {
                    written += 1;
                }
            }
            idx += 2;
        }
    }
    written
}

fn stamp_disk(
    buf: &mut PixelBuffer,
    clamped: Rect2i,
    cx: i32,
    cy: i32,
    thickness: u32,
    color: Color,
    constraints: &EditConstraints,
    visited: &mut [bool],
) -> usize {
    let w = clamped.w as usize;
    let clamped_thickness = (thickness as f32).clamp(1.0, 256.0);
    let r = (clamped_thickness - 1.0) * 0.5;
    let r_lim_sq = (r + 0.25) * (r + 0.25);
    let ri = (r.ceil() as i32).min(128);

    let mut written = 0usize;
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            if (dx * dx + dy * dy) as f32 > r_lim_sq {
                continue;
            }
            let Some(px) = cx.checked_add(dx) else {
                continue;
            };
            let Some(py) = cy.checked_add(dy) else {
                continue;
            };
            if !clamped.contains(px, py) {
                continue;
            }
            let idx = (py - clamped.y) as usize * w + (px - clamped.x) as usize;
            if visited[idx] {
                continue;
            }
            visited[idx] = true;
            if constraints.apply_pixel(buf, px, py, color, clamped) {
                written += 1;
            }
        }
    }
    written
}

/// Draw a uniform Catmull-Rom spline through `control_points`.
///
/// When `filled && closed`, scanline-fills the enclosed polygon with the even-odd rule.
/// Otherwise strokes the polyline, applying `pixel_perfect_filter` when `thickness <= 1`
/// or a crisp round pixel stamp when `thickness > 1`.
pub fn draw_pixel_perfect_curve(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    control_points: &[(f32, f32)],
    color: Color,
    closed: bool,
    filled: bool,
    thickness: u32,
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty()
        || control_points.is_empty()
        || control_points
            .iter()
            .any(|&(x, y)| !x.is_finite() || !y.is_finite())
    {
        return 0;
    }

    let thickness = thickness.clamp(1, 256);
    let w = clamped.w as usize;
    let h = clamped.h as usize;

    if control_points.len() == 1 {
        let fx = control_points[0].0 as f64;
        let fy = control_points[0].1 as f64;
        let pad = if thickness <= 1 { 1.0 } else { 129.0 };
        if fx < clamped.x as f64 - pad
            || fx > clamped.right() as f64 + pad
            || fy < clamped.y as f64 - pad
            || fy > clamped.bottom() as f64 + pad
        {
            return 0;
        }
        let px = fx.round() as i32;
        let py = fy.round() as i32;
        if thickness <= 1 {
            return usize::from(constraints.apply_pixel(buf, px, py, color, clamped));
        }
        let mut visited = vec![false; w * h];
        return stamp_disk(buf, clamped, px, py, thickness, color, constraints, &mut visited);
    }

    let sampled = sample_catmull_rom(control_points, closed);
    if sampled.is_empty() {
        return 0;
    }
    if filled && closed && sampled.len() >= 3 {
        return scanline_fill_polygon(buf, clamped, &sampled, color, constraints);
    }

    let pad = if thickness <= 1 {
        4.0
    } else {
        ((thickness as f64 - 1.0) * 0.5).ceil().min(128.0) + 4.0
    };
    let clip_min_x = (clamped.x as f64 - pad).max(PRIMITIVE_COORD_MIN as f64);
    let clip_min_y = (clamped.y as f64 - pad).max(PRIMITIVE_COORD_MIN as f64);
    let clip_max_x = ((clamped.right() - 1) as f64 + pad).min(PRIMITIVE_COORD_MAX as f64);
    let clip_max_y = ((clamped.bottom() - 1) as f64 + pad).min(PRIMITIVE_COORD_MAX as f64);

    let mut raster_pts: Vec<(i32, i32)> = Vec::with_capacity(sampled.len() * 2);
    let push_clipped_segment = |p0: (f32, f32), p1: (f32, f32), out: &mut Vec<(i32, i32)>| {
        if let Some(((ax, ay), (bx, by))) = clip_line_to_rect_f64(
            p0.0 as f64,
            p0.1 as f64,
            p1.0 as f64,
            p1.1 as f64,
            clip_min_x,
            clip_min_y,
            clip_max_x,
            clip_max_y,
        ) {
            let (x0, y0) = (ax.round() as i32, ay.round() as i32);
            let (x1, y1) = (bx.round() as i32, by.round() as i32);
            for p in bresenham_points(x0, y0, x1, y1) {
                if out.last().copied() != Some(p) {
                    out.push(p);
                }
            }
        }
    };

    for w_pts in sampled.windows(2) {
        push_clipped_segment(w_pts[0], w_pts[1], &mut raster_pts);
    }
    if closed && sampled.len() >= 2 {
        let first = sampled[0];
        let last = *sampled.last().unwrap();
        if first != last {
            push_clipped_segment(last, first, &mut raster_pts);
        }
    }

    let mut visited = vec![false; w * h];
    let mut written = 0usize;

    if thickness <= 1 {
        let clean = pixel_perfect_filter(&raster_pts);
        for (px, py) in clean {
            if !clamped.contains(px, py) {
                continue;
            }
            let idx = (py - clamped.y) as usize * w + (px - clamped.x) as usize;
            if visited[idx] {
                continue;
            }
            visited[idx] = true;
            if constraints.apply_pixel(buf, px, py, color, clamped) {
                written += 1;
            }
        }
    } else {
        for (px, py) in raster_pts {
            written += stamp_disk(buf, clamped, px, py, thickness, color, constraints, &mut visited);
        }
    }

    written
}

/// Exact signed distance from point `(px, py)` to a tapered capsule connecting
/// `(x0, y0)` (radius `r0`) and `(x1, y1)` (radius `r1`).
fn sdf_tapered_capsule(
    px: f32,
    py: f32,
    x0: f32,
    y0: f32,
    r0: f32,
    x1: f32,
    y1: f32,
    r1: f32,
) -> f32 {
    let r0 = r0.max(0.0);
    let r1 = r1.max(0.0);
    let bax = x1 - x0;
    let bay = y1 - y0;
    let l2 = bax * bax + bay * bay;
    if l2 < 1e-8 {
        return (px - x0).hypot(py - y0) - r0.max(r1);
    }

    let l = l2.sqrt();
    let dx = bax / l;
    let dy = bay / l;
    let pax = px - x0;
    let pay = py - y0;

    let u = pax * dx + pay * dy;
    let v = (pax * (-dy) + pay * dx).abs();
    let dr = r0 - r1;
    let a2 = l2 - dr * dr;
    if a2 <= 1e-6 {
        let d0 = (px - x0).hypot(py - y0) - r0;
        let d1 = (px - x1).hypot(py - y1) - r1;
        return d0.min(d1);
    }

    let a = a2.sqrt();
    let k = v * (-dr) + u * a;
    if k < 0.0 {
        return u.hypot(v) - r0;
    }
    if k > a * l {
        return (u - l).hypot(v) - r1;
    }
    (v * a + u * dr) / l - r0
}

/// Draw a crisp tapered capsule between `p0` (radius `r0`) and `p1` (radius `r1`)
/// by evaluating analytical distance from each pixel center `(x + 0.5, y + 0.5)`.
pub fn draw_tapered_capsule(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    p0: (f32, f32),
    r0: f32,
    p1: (f32, f32),
    r1: f32,
    color: Color,
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty() {
        return 0;
    }
    let r0 = r0.max(0.0);
    let r1 = r1.max(0.0);
    let min_x = ((p0.0 - r0).min(p1.0 - r1).floor() as i32).max(clamped.x);
    let max_x = ((p0.0 + r0).max(p1.0 + r1).ceil() as i32).min(clamped.right() - 1);
    let min_y = ((p0.1 - r0).min(p1.1 - r1).floor() as i32).max(clamped.y);
    let max_y = ((p0.1 + r0).max(p1.1 + r1).ceil() as i32).min(clamped.bottom() - 1);
    if min_x > max_x || min_y > max_y {
        return 0;
    }

    let mut written = 0usize;
    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            if sdf_tapered_capsule(px, py, p0.0, p0.1, r0, p1.0, p1.1, r1) <= 0.0
                && constraints.apply_pixel(buf, x, y, color, clamped)
            {
                written += 1;
            }
        }
    }
    written
}

/// Draw connected tapered capsules across consecutive `(x, y, r)` joints
/// (or a single circle when `joints.len() == 1`).
pub fn draw_limb_chain(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    joints: &[(f32, f32, f32)],
    color: Color,
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty() || joints.is_empty() {
        return 0;
    }
    if joints.len() == 1 {
        let (x, y, r) = joints[0];
        return draw_tapered_capsule(buf, clamped, (x, y), r, (x, y), r, color, constraints);
    }

    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(jx, jy, jr) in joints {
        let r = jr.max(0.0);
        min_x = min_x.min(jx - r);
        max_x = max_x.max(jx + r);
        min_y = min_y.min(jy - r);
        max_y = max_y.max(jy + r);
    }

    let x0 = (min_x.floor() as i32).max(clamped.x);
    let x1 = (max_x.ceil() as i32).min(clamped.right() - 1);
    let y0 = (min_y.floor() as i32).max(clamped.y);
    let y1 = (max_y.ceil() as i32).min(clamped.bottom() - 1);
    if x0 > x1 || y0 > y1 {
        return 0;
    }

    let mut written = 0usize;
    for y in y0..=y1 {
        let py = y as f32 + 0.5;
        for x in x0..=x1 {
            let px = x as f32 + 0.5;
            let mut d = f32::INFINITY;
            for seg in joints.windows(2) {
                let sd = sdf_tapered_capsule(
                    px, py, seg[0].0, seg[0].1, seg[0].2, seg[1].0, seg[1].1, seg[1].2,
                );
                if sd < d {
                    d = sd;
                }
            }
            if d <= 0.0 && constraints.apply_pixel(buf, x, y, color, clamped) {
                written += 1;
            }
        }
    }
    written
}

/// Boolean combination operator for 2D SDF nodes.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SdfOp {
    Union,
    SmoothUnion { k: f32 },
    Subtract,
    Intersect,
}

/// 2D signed distance field primitive shapes.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum SdfPrimitive {
    Circle { cx: f32, cy: f32, r: f32 },
    Ellipse { cx: f32, cy: f32, rx: f32, ry: f32 },
    Box { cx: f32, cy: f32, hx: f32, hy: f32 },
    RoundedBox { cx: f32, cy: f32, hx: f32, hy: f32, r: f32 },
    Capsule { x0: f32, y0: f32, r0: f32, x1: f32, y1: f32, r1: f32 },
    Polygon { points: Vec<[f32; 2]> },
}

/// A single SDF CSG node pairing a boolean operator with a geometric primitive.
#[derive(Clone, Debug)]
pub struct SdfNode {
    pub op: SdfOp,
    pub primitive: SdfPrimitive,
}

fn sdf_polygon(px: f32, py: f32, points: &[[f32; 2]]) -> f32 {
    let n = points.len();
    if n < 3 {
        return f32::INFINITY;
    }
    let mut min_d2 = f32::INFINITY;
    let mut sign = 1.0_f32;

    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        let ex = b[0] - a[0];
        let ey = b[1] - a[1];
        let wx = px - a[0];
        let wy = py - a[1];
        let e_len2 = ex * ex + ey * ey;
        let t = if e_len2 > 1e-10 {
            ((wx * ex + wy * ey) / e_len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bx = wx - ex * t;
        let by = wy - ey * t;
        let d2 = bx * bx + by * by;
        if d2 < min_d2 {
            min_d2 = d2;
        }

        let c1 = py >= a[1];
        let c2 = py < b[1];
        let c3 = ex * wy > ey * wx;
        if (c1 && c2 && c3) || (!c1 && !c2 && !c3) {
            sign = -sign;
        }
    }

    sign * min_d2.sqrt()
}

fn eval_primitive(px: f32, py: f32, prim: &SdfPrimitive) -> f32 {
    match prim {
        SdfPrimitive::Circle { cx, cy, r } => (px - cx).hypot(py - cy) - r.max(0.0),
        SdfPrimitive::Ellipse { cx, cy, rx, ry } => {
            let rx = rx.abs().max(1e-4);
            let ry = ry.abs().max(1e-4);
            let dx = px - cx;
            let dy = py - cy;
            let k0 = (dx / rx).hypot(dy / ry);
            if k0 < 1e-6 {
                return -rx.min(ry);
            }
            let k1 = (dx / (rx * rx)).hypot(dy / (ry * ry));
            k0 * (k0 - 1.0) / k1.max(1e-6)
        }
        SdfPrimitive::Box { cx, cy, hx, hy } => {
            let qx = (px - cx).abs() - hx.max(0.0);
            let qy = (py - cy).abs() - hy.max(0.0);
            qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0)
        }
        SdfPrimitive::RoundedBox { cx, cy, hx, hy, r } => {
            let hx = hx.max(0.0);
            let hy = hy.max(0.0);
            let rr = r.max(0.0).min(hx.min(hy));
            let qx = (px - cx).abs() - (hx - rr);
            let qy = (py - cy).abs() - (hy - rr);
            qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rr
        }
        SdfPrimitive::Capsule {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        } => sdf_tapered_capsule(px, py, *x0, *y0, *r0, *x1, *y1, *r1),
        SdfPrimitive::Polygon { points } => sdf_polygon(px, py, points),
    }
}

#[inline]
fn combine_sdf(acc: f32, d: f32, op: &SdfOp) -> f32 {
    match *op {
        SdfOp::Union => acc.min(d),
        SdfOp::SmoothUnion { k } => {
            if k <= 1e-5 {
                acc.min(d)
            } else {
                let h = (k - (acc - d).abs()).max(0.0) / k;
                acc.min(d) - h * h * k * 0.25
            }
        }
        SdfOp::Subtract => acc.max(-d),
        SdfOp::Intersect => acc.max(d),
    }
}

/// Evaluate a sequence of 2D SDF CSG nodes and rasterize all pixels where `sdf <= 0.0`.
pub fn eval_sdf_boolean(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    nodes: &[SdfNode],
    color: Color,
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty() || nodes.is_empty() {
        return 0;
    }

    let mut written = 0usize;
    for y in clamped.y..clamped.bottom() {
        let py = y as f32 + 0.5;
        for x in clamped.x..clamped.right() {
            let px = x as f32 + 0.5;
            let mut d = eval_primitive(px, py, &nodes[0].primitive);
            for node in &nodes[1..] {
                let nd = eval_primitive(px, py, &node.primitive);
                d = combine_sdf(d, nd, &node.op);
            }
            if d <= 0.0 && constraints.apply_pixel(buf, x, y, color, clamped) {
                written += 1;
            }
        }
    }
    written
}

/// Map a 2D pixel pattern onto the front hemisphere of a vertical cylinder using
/// inverse trigonometric sampling so every destination pixel maps cleanly with zero holes.
pub fn draw_cylindrical_wrap(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    center_x: f32,
    y_top: i32,
    radius_x: f32,
    curvature_y: f32,
    yaw_deg: f32,
    pattern: &[Vec<Option<Color>>],
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty() || radius_x <= 0.0 || pattern.is_empty() {
        return 0;
    }

    let pat_h = pattern.len() as i32;
    let yaw_rad = yaw_deg.to_radians();
    let x_min = ((center_x - radius_x).floor() as i32).max(clamped.x);
    let x_max = ((center_x + radius_x).ceil() as i32).min(clamped.right() - 1);
    if x_min > x_max {
        return 0;
    }

    let mut written = 0usize;
    for py in clamped.y..clamped.bottom() {
        for px in x_min..=x_max {
            let sin_t = (px as f32 + 0.5 - center_x) / radius_x;
            if !(-1.0..=1.0).contains(&sin_t) {
                continue;
            }
            let theta = sin_t.asin();
            let cos_t = (1.0 - sin_t * sin_t).max(0.0).sqrt();

            let src_y = ((py - y_top) as f32 - curvature_y * cos_t).floor() as i32;
            if src_y < 0 || src_y >= pat_h {
                continue;
            }
            let row = &pattern[src_y as usize];
            if row.is_empty() {
                continue;
            }

            let u = ((theta + yaw_rad) / PI + 0.5).rem_euclid(1.0);
            let src_x = ((u * row.len() as f32).floor() as usize).min(row.len() - 1);

            if let Some(c) = row[src_x] {
                if c.a > 0 && constraints.apply_pixel(buf, px, py, c, clamped) {
                    written += 1;
                }
            }
        }
    }
    written
}

/// Source half used when mirroring across a vertical symmetry axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SymmetrySourceSide {
    LeftToRight,
    RightToLeft,
}

/// Mirror opaque pixels across `axis_x` from `side` to the opposite side.
///
/// When `far_scale < 1.0` (e.g., `0.6` for a 3/4 view), backward sampling foreshortens
/// the destination side cleanly with zero gaps.
pub fn apply_symmetry(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    axis_x: f32,
    side: SymmetrySourceSide,
    far_scale: f32,
    constraints: &EditConstraints,
) -> usize {
    let clamped = clamp_rect(buf, rect);
    if clamped.is_empty() || far_scale <= 0.0 {
        return 0;
    }

    let w = clamped.w as usize;
    let h = clamped.h as usize;
    let mut snapshot = vec![Color::TRANSPARENT; w * h];
    for ly in 0..h {
        let cy = (clamped.y + ly as i32) as usize;
        for lx in 0..w {
            let cx = (clamped.x + lx as i32) as usize;
            if let Some(c) = buf.get_pixel(cx, cy) {
                snapshot[ly * w + lx] = c;
            }
        }
    }

    let mut written = 0usize;
    for ly in 0..h {
        let y = clamped.y + ly as i32;
        for lx in 0..w {
            let x = clamped.x + lx as i32;
            let px = x as f32 + 0.5;
            let dx = px - axis_x;
            let is_dest = match side {
                SymmetrySourceSide::LeftToRight => dx > 0.0,
                SymmetrySourceSide::RightToLeft => dx < 0.0,
            };
            if !is_dest {
                continue;
            }

            let src_px = axis_x - dx / far_scale;
            let src_x = src_px.floor() as i32;
            if src_x < clamped.x || src_x >= clamped.right() {
                continue;
            }

            let c = snapshot[ly * w + (src_x - clamped.x) as usize];
            if c.a > 0 && constraints.apply_pixel(buf, x, y, c, clamped) {
                written += 1;
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_perfect_filter_strips_l_corners_preserving_endpoints() {
        let raw = vec![(0, 0), (1, 0), (1, 1), (2, 1), (2, 2), (3, 2), (3, 3)];
        let filtered = pixel_perfect_filter(&raw);
        assert_eq!(filtered, vec![(0, 0), (1, 1), (2, 2), (3, 3)]);
        assert_eq!(filtered.first().copied(), raw.first().copied());
        assert_eq!(filtered.last().copied(), raw.last().copied());
    }

    #[test]
    fn tapered_capsule_is_symmetric_and_crisp() {
        let mut buf = PixelBuffer::new(32, 32);
        let rect = Rect2i::new(0, 0, 32, 32);
        let col = Color::rgb(200, 100, 50);
        let count = draw_tapered_capsule(
            &mut buf,
            rect,
            (16.0, 6.0),
            5.0,
            (16.0, 26.0),
            2.0,
            col,
            &EditConstraints::none(),
        );
        assert!(count > 50);

        for y in 0..32 {
            for x in 0..32 {
                let c = buf.get_pixel(x, y).unwrap();
                assert!(c == Color::TRANSPARENT || c == col, "unexpected AA pixel at ({x},{y})");
                let mirror = buf.get_pixel(31 - x, y).unwrap();
                assert_eq!(c, mirror, "horizontal symmetry mismatch at ({x},{y})");
            }
        }
        // Top half (r0=5) should be wider than bottom half (r1=2).
        let width_at = |y: usize| -> usize {
            (0..32).filter(|&x| buf.get_pixel(x, y).unwrap().a > 0).count()
        };
        assert!(width_at(8) > width_at(24));
    }

    #[test]
    fn sdf_smooth_union_and_subtract_work() {
        let rect = Rect2i::new(0, 0, 32, 32);
        let col = Color::rgb(90, 180, 220);

        // Compare hard union vs smooth union of two circles; smooth union adds neck pixels.
        let hard_nodes = vec![
            SdfNode {
                op: SdfOp::Union,
                primitive: SdfPrimitive::Circle { cx: 11.0, cy: 16.0, r: 6.0 },
            },
            SdfNode {
                op: SdfOp::Union,
                primitive: SdfPrimitive::Circle { cx: 21.0, cy: 16.0, r: 6.0 },
            },
        ];
        let smooth_nodes = vec![
            SdfNode {
                op: SdfOp::Union,
                primitive: SdfPrimitive::Circle { cx: 11.0, cy: 16.0, r: 6.0 },
            },
            SdfNode {
                op: SdfOp::SmoothUnion { k: 4.0 },
                primitive: SdfPrimitive::Circle { cx: 21.0, cy: 16.0, r: 6.0 },
            },
        ];
        let mut hard_buf = PixelBuffer::new(32, 32);
        let mut smooth_buf = PixelBuffer::new(32, 32);
        let hard_n = eval_sdf_boolean(&mut hard_buf, rect, &hard_nodes, col, &EditConstraints::none());
        let smooth_n = eval_sdf_boolean(&mut smooth_buf, rect, &smooth_nodes, col, &EditConstraints::none());
        assert!(smooth_n > hard_n, "smooth union ({smooth_n}) should fill neck vs hard union ({hard_n})");

        // Subtract a smaller circle from the center of a box.
        let sub_nodes = vec![
            SdfNode {
                op: SdfOp::Union,
                primitive: SdfPrimitive::Box { cx: 16.0, cy: 16.0, hx: 10.0, hy: 10.0 },
            },
            SdfNode {
                op: SdfOp::Subtract,
                primitive: SdfPrimitive::Circle { cx: 16.0, cy: 16.0, r: 4.0 },
            },
        ];
        let mut sub_buf = PixelBuffer::new(32, 32);
        let sub_n = eval_sdf_boolean(&mut sub_buf, rect, &sub_nodes, col, &EditConstraints::none());
        assert!(sub_n > 100);
        assert_eq!(sub_buf.get_pixel(16, 16), Some(Color::TRANSPARENT));
        assert_eq!(sub_buf.get_pixel(8, 16), Some(col));
    }

    #[test]
    fn cylindrical_wrap_is_non_empty_and_bounds_safe() {
        let mut buf = PixelBuffer::new(32, 32);
        let rect = Rect2i::new(4, 4, 24, 24);
        let c1 = Color::rgb(210, 60, 60);
        let c2 = Color::rgb(240, 210, 80);
        let pattern: Vec<Vec<Option<Color>>> = (0..10)
            .map(|r| {
                (0..16)
                    .map(|c| Some(if (r + c) % 2 == 0 { c1 } else { c2 }))
                    .collect()
            })
            .collect();

        let written = draw_cylindrical_wrap(
            &mut buf,
            rect,
            16.0,
            8,
            8.0,
            2.0,
            15.0,
            &pattern,
            &EditConstraints::none(),
        );
        assert!(written > 80, "expected substantial wrapped area, got {written}");
        // Outside rect must remain untouched.
        for x in 0..32 {
            assert_eq!(buf.get_pixel(x, 0), Some(Color::TRANSPARENT));
            assert_eq!(buf.get_pixel(x, 31), Some(Color::TRANSPARENT));
        }
    }

    #[test]
    fn symmetry_foreshortens_without_gaps() {
        let mut buf = PixelBuffer::new(32, 16);
        let rect = Rect2i::new(0, 0, 32, 16);
        let col = Color::rgb(120, 200, 140);
        for y in 4..12 {
            for x in 6..16 {
                buf.set_pixel(x, y, col);
            }
        }
        let written = apply_symmetry(
            &mut buf,
            rect,
            16.0,
            SymmetrySourceSide::LeftToRight,
            0.6,
            &EditConstraints::none(),
        );
        assert!(written > 0);
        // Right side should be contiguous from x=16 to x=21 (10 * 0.6 = 6 px wide).
        for x in 16..22 {
            assert_eq!(buf.get_pixel(x, 8), Some(col), "gap at x={x}");
        }
        assert_eq!(buf.get_pixel(23, 8), Some(Color::TRANSPARENT));
    }

    #[test]
    fn bresenham_and_curve_guard_extreme_and_nan_inputs() {
        let pts = bresenham_points(-1_000_000_000, 0, 1_000_000_000, 0);
        assert_eq!(pts.len(), MAX_PRIMITIVE_LINE_POINTS);
        assert_eq!(pts.first(), Some(&(-16_384, 0)));
        assert_eq!(pts.last(), Some(&(16_384, 0)));

        let outside = bresenham_points(100_000, 100_000, 200_000, 100_000);
        assert!(outside.is_empty());

        let mut buf = PixelBuffer::new(32, 32);
        let rect = Rect2i::new(0, 0, 32, 32);
        let col = Color::rgb(255, 80, 40);

        // Extreme coordinates crossing canvas: must clip cleanly and draw without OOM.
        let written = draw_pixel_perfect_curve(
            &mut buf,
            rect,
            &[(-1e10, 16.0), (1e10, 16.0)],
            col,
            false,
            false,
            u32::MAX,
            &EditConstraints::none(),
        );
        assert!(written > 0 && written <= 32 * 32);

        // NaN / Inf control points must return 0 without panicking or drawing.
        let mut nan_buf = PixelBuffer::new(16, 16);
        let nan_written = draw_pixel_perfect_curve(
            &mut nan_buf,
            Rect2i::new(0, 0, 16, 16),
            &[(f32::NAN, 4.0), (10.0, f32::INFINITY)],
            col,
            false,
            false,
            1,
            &EditConstraints::none(),
        );
        assert_eq!(nan_written, 0);
    }
}
