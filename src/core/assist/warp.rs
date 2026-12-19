//! Surgical component-level pixel transforms and palette-pure piecewise anchor warping.
//!
//! Pure core module: operates directly on `PixelBuffer` with `EditConstraints` and
//! never introduces interpolated or off-palette colors.

use std::collections::{HashMap, HashSet};

use crate::core::assist::color_ramp::color_to_oklab;
use crate::core::assist::constraints::EditConstraints;
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;
use crate::core::transform::{rotate_with, TransformAlgorithm};

/// Surgical operation applied to an explicit set of component pixel coordinates.
#[derive(Clone, Debug)]
pub enum ComponentEditOp {
    Move { dx: i32, dy: i32 },
    Erase,
    RecolorRamp { ramp: Vec<Color> },
    Rotate { angle_deg: f32, algorithm: TransformAlgorithm },
}

/// Apply a surgical `ComponentEditOp` to ONLY the specified `pixels` inside `buf`,
/// writing results back within `rect` while respecting `constraints`.
/// Returns the number of pixels modified/written.
pub fn edit_component_pixels(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    pixels: &[(i32, i32)],
    op: &ComponentEditOp,
    constraints: &EditConstraints,
) -> usize {
    let canvas_rect = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    let clamped = rect.intersection(canvas_rect);
    if clamped.is_empty() || pixels.is_empty() {
        return 0;
    }

    // Deduplicate and extract opaque component pixels within canvas bounds.
    let mut seen: HashSet<(i32, i32)> = HashSet::with_capacity(pixels.len());
    let mut extracted: Vec<(i32, i32, Color)> = Vec::with_capacity(pixels.len());
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;

    for &(x, y) in pixels {
        if x < 0 || y < 0 || x >= buf.width() as i32 || y >= buf.height() as i32 {
            continue;
        }
        if !seen.insert((x, y)) {
            continue;
        }
        if let Some(c) = buf.get_pixel(x as usize, y as usize) {
            if c.a > 0 {
                extracted.push((x, y, c));
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }

    if extracted.is_empty() {
        return 0;
    }

    match op {
        ComponentEditOp::Erase => {
            let mut cleared = 0usize;
            for &(x, y, _) in &extracted {
                if buf.set_pixel(x as usize, y as usize, Color::TRANSPARENT) {
                    cleared += 1;
                }
            }
            cleared
        }
        ComponentEditOp::Move { dx, dy } => {
            for &(x, y, _) in &extracted {
                buf.set_pixel(x as usize, y as usize, Color::TRANSPARENT);
            }
            let mut written = 0usize;
            for &(x, y, c) in &extracted {
                if constraints.apply_pixel(buf, x + *dx, y + *dy, c, clamped) {
                    written += 1;
                }
            }
            written
        }
        ComponentEditOp::RecolorRamp { ramp } => {
            if ramp.is_empty() {
                return 0;
            }
            let mut unique: Vec<Color> = Vec::new();
            let mut color_seen: HashSet<u32> = HashSet::new();
            for &(_, _, c) in &extracted {
                if color_seen.insert(c.to_packed()) {
                    unique.push(c);
                }
            }
            unique.sort_by(|a, b| {
                let la = color_to_oklab(*a)[0];
                let lb = color_to_oklab(*b)[0];
                la.total_cmp(&lb).then_with(|| a.to_packed().cmp(&b.to_packed()))
            });

            let mut remap: HashMap<u32, Color> = HashMap::with_capacity(unique.len());
            let n = unique.len();
            for (i, c) in unique.into_iter().enumerate() {
                let ramp_idx = if n == 1 {
                    ramp.len() / 2
                } else {
                    ((i as f32 / (n - 1) as f32) * (ramp.len() - 1) as f32).round() as usize
                };
                remap.insert(c.to_packed(), ramp[ramp_idx.min(ramp.len() - 1)]);
            }

            let mut written = 0usize;
            for &(x, y, c) in &extracted {
                let mapped = remap.get(&c.to_packed()).copied().unwrap_or(c);
                if constraints.apply_pixel(buf, x, y, mapped, clamped) {
                    written += 1;
                }
            }
            written
        }
        ComponentEditOp::Rotate {
            angle_deg,
            algorithm,
        } => {
            let bw = (max_x - min_x + 1) as usize;
            let bh = (max_y - min_y + 1) as usize;
            let mut src_bytes = vec![0u8; bw * bh * 4];
            for &(x, y, c) in &extracted {
                let lx = (x - min_x) as usize;
                let ly = (y - min_y) as usize;
                let off = (ly * bw + lx) * 4;
                src_bytes[off] = c.r;
                src_bytes[off + 1] = c.g;
                src_bytes[off + 2] = c.b;
                src_bytes[off + 3] = c.a;
            }

            for &(x, y, _) in &extracted {
                buf.set_pixel(x as usize, y as usize, Color::TRANSPARENT);
            }

            let (rot_bytes, rw, rh) = rotate_with(&src_bytes, bw, bh, *angle_deg, *algorithm);
            if rw == 0 || rh == 0 {
                return 0;
            }

            let cx = min_x as f32 + bw as f32 * 0.5;
            let cy = min_y as f32 + bh as f32 * 0.5;
            let dst_x0 = (cx - rw as f32 * 0.5).round() as i32;
            let dst_y0 = (cy - rh as f32 * 0.5).round() as i32;

            let mut written = 0usize;
            for ry in 0..rh {
                for rx in 0..rw {
                    let off = (ry * rw + rx) * 4;
                    let a = rot_bytes[off + 3];
                    if a == 0 {
                        continue;
                    }
                    let c = Color::rgba(
                        rot_bytes[off],
                        rot_bytes[off + 1],
                        rot_bytes[off + 2],
                        a,
                    );
                    if constraints.apply_pixel(
                        buf,
                        dst_x0 + rx as i32,
                        dst_y0 + ry as i32,
                        c,
                        clamped,
                    ) {
                        written += 1;
                    }
                }
            }
            written
        }
    }
}

/// Source-to-destination anchor correspondence for piecewise radial-basis warping.
#[derive(Clone, Copy, Debug)]
pub struct AnchorPair {
    pub src: (f32, f32),
    pub dst: (f32, f32),
}

/// Warp pixels inside `rect` using inverse Shepard radial-basis interpolation
/// (`dst -> src`) with nearest-neighbor sampling (100% palette-pure, zero blur).
///
/// When `falloff_radius > 0.0`, each anchor's displacement contribution is attenuated
/// by `1.0 / (1.0 + dist_sq / r2)^2` so regions far from anchors remain stationary.
pub fn piecewise_anchor_warp(
    buf: &mut PixelBuffer,
    rect: Rect2i,
    anchors: &[AnchorPair],
    falloff_radius: f32,
    constraints: &EditConstraints,
) -> usize {
    let canvas_rect = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    let clamped = rect.intersection(canvas_rect);
    if clamped.is_empty() || anchors.is_empty() {
        return 0;
    }

    let w = clamped.w as usize;
    let h = clamped.h as usize;

    // Snapshot source pixels inside clamped rect.
    let mut snapshot = vec![Color::TRANSPARENT; w * h];
    for ly in 0..h {
        let cy = (clamped.y + ly as i32) as usize;
        for lx in 0..w {
            let cx = (clamped.x + lx as i32) as usize;
            snapshot[ly * w + lx] = buf.get_pixel(cx, cy).unwrap_or(Color::TRANSPARENT);
        }
    }

    let r2 = if falloff_radius > 0.0 && falloff_radius.is_finite() {
        Some(falloff_radius * falloff_radius)
    } else {
        None
    };

    let mut warped = vec![Color::TRANSPARENT; w * h];
    for ly in 0..h {
        let py = (clamped.y + ly as i32) as f32;
        for lx in 0..w {
            let px = (clamped.x + lx as i32) as f32;

            let mut sum_w = 0.0f32;
            let mut sum_dx = 0.0f32;
            let mut sum_dy = 0.0f32;

            for a in anchors {
                let ddx = px - a.dst.0;
                let ddy = py - a.dst.1;
                let dist_sq = ddx * ddx + ddy * ddy;
                let base_w = 1.0 / (dist_sq + 0.25);
                let falloff = match r2 {
                    Some(radius_sq) => {
                        let t = 1.0 + dist_sq / radius_sq;
                        1.0 / (t * t)
                    }
                    None => 1.0,
                };
                let disp_x = a.src.0 - a.dst.0;
                let disp_y = a.src.1 - a.dst.1;
                sum_w += base_w;
                sum_dx += base_w * falloff * disp_x;
                sum_dy += base_w * falloff * disp_y;
            }

            let (inv_dx, inv_dy) = if sum_w > 0.0 {
                (sum_dx / sum_w, sum_dy / sum_w)
            } else {
                (0.0, 0.0)
            };

            let sx = (px + inv_dx).round() as i32;
            let sy = (py + inv_dy).round() as i32;
            if clamped.contains(sx, sy) {
                let slx = (sx - clamped.x) as usize;
                let sly = (sy - clamped.y) as usize;
                warped[ly * w + lx] = snapshot[sly * w + slx];
            }
        }
    }

    let has_palette_lock = constraints.palette_lock.is_some();
    let mut written = 0usize;
    for ly in 0..h {
        let y = clamped.y + ly as i32;
        for lx in 0..w {
            let x = clamped.x + lx as i32;
            let old_c = snapshot[ly * w + lx];
            let new_c = warped[ly * w + lx];
            if new_c != old_c || (new_c.a > 0 && has_palette_lock) {
                if constraints.apply_pixel(buf, x, y, new_c, clamped) {
                    written += 1;
                }
            }
        }
    }

    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_component_preserves_palette_purity_and_leaves_other_pixels_untouched() {
        let mut buf = PixelBuffer::new(32, 32);
        let c_dark = Color::rgb(30, 40, 60);
        let c_light = Color::rgb(200, 180, 120);
        let c_bg = Color::rgb(90, 200, 90);

        // Background marker outside component.
        buf.set_pixel(2, 2, c_bg);

        // 4x10 vertical bar at x=14..18, y=11..21.
        let mut comp_pixels = Vec::new();
        for y in 11..21 {
            for x in 14..18 {
                let col = if x < 16 { c_dark } else { c_light };
                buf.set_pixel(x, y, col);
                comp_pixels.push((x as i32, y as i32));
            }
        }

        let rect = Rect2i::new(0, 0, 32, 32);
        let written = edit_component_pixels(
            &mut buf,
            rect,
            &comp_pixels,
            &ComponentEditOp::Rotate {
                angle_deg: 30.0,
                algorithm: TransformAlgorithm::RotSprite,
            },
            &EditConstraints::none(),
        );
        assert!(written > 0);
        // Untouched background pixel must remain intact.
        assert_eq!(buf.get_pixel(2, 2), Some(c_bg));

        // Every opaque pixel in the buffer must belong strictly to the original palette.
        let allowed: HashSet<u32> = [c_dark.to_packed(), c_light.to_packed(), c_bg.to_packed()]
            .into_iter()
            .collect();
        for y in 0..32 {
            for x in 0..32 {
                let c = buf.get_pixel(x, y).unwrap();
                if c.a > 0 {
                    assert!(
                        allowed.contains(&c.to_packed()),
                        "unexpected interpolated color {:?} at ({x},{y})",
                        c
                    );
                }
            }
        }
    }

    #[test]
    fn move_erase_and_recolor_component_ops() {
        let mut buf = PixelBuffer::new(16, 16);
        let dark = Color::rgb(20, 20, 20);
        let light = Color::rgb(220, 220, 220);
        buf.set_pixel(4, 4, dark);
        buf.set_pixel(5, 4, light);
        let pixels = vec![(4, 4), (5, 4)];
        let rect = Rect2i::new(0, 0, 16, 16);

        // Recolor onto a 2-stop red ramp.
        let red_dark = Color::rgb(80, 10, 10);
        let red_light = Color::rgb(240, 100, 90);
        let n = edit_component_pixels(
            &mut buf,
            rect,
            &pixels,
            &ComponentEditOp::RecolorRamp {
                ramp: vec![red_dark, red_light],
            },
            &EditConstraints::none(),
        );
        assert_eq!(n, 2);
        assert_eq!(buf.get_pixel(4, 4), Some(red_dark));
        assert_eq!(buf.get_pixel(5, 4), Some(red_light));

        // Move by (+3, +2).
        let n_move = edit_component_pixels(
            &mut buf,
            rect,
            &pixels,
            &ComponentEditOp::Move { dx: 3, dy: 2 },
            &EditConstraints::none(),
        );
        assert_eq!(n_move, 2);
        assert_eq!(buf.get_pixel(4, 4), Some(Color::TRANSPARENT));
        assert_eq!(buf.get_pixel(7, 6), Some(red_dark));
        assert_eq!(buf.get_pixel(8, 6), Some(red_light));

        // Erase moved pixels.
        let n_erase = edit_component_pixels(
            &mut buf,
            rect,
            &[(7, 6), (8, 6)],
            &ComponentEditOp::Erase,
            &EditConstraints::none(),
        );
        assert_eq!(n_erase, 2);
        assert_eq!(buf.get_pixel(7, 6), Some(Color::TRANSPARENT));
        assert_eq!(buf.get_pixel(8, 6), Some(Color::TRANSPARENT));
    }

    #[test]
    fn anchor_warp_displaces_pixels_and_preserves_palette_purity() {
        let mut buf = PixelBuffer::new(32, 32);
        let c1 = Color::rgb(50, 100, 180);
        let c2 = Color::rgb(230, 190, 60);

        for y in 10..15 {
            for x in 10..15 {
                buf.set_pixel(x, y, if (x + y) % 2 == 0 { c1 } else { c2 });
            }
        }

        let rect = Rect2i::new(0, 0, 32, 32);
        let anchors = [AnchorPair {
            src: (12.0, 12.0),
            dst: (17.0, 12.0),
        }];
        let written = piecewise_anchor_warp(&mut buf, rect, &anchors, 0.0, &EditConstraints::none());
        assert!(written > 0);

        // Original center (12, 12) moved to (17, 12).
        assert_eq!(buf.get_pixel(17, 12), Some(c1));
        assert_eq!(buf.get_pixel(12, 12), Some(Color::TRANSPARENT));

        // 100% palette pure (zero blur / interpolation).
        let allowed: HashSet<u32> = [c1.to_packed(), c2.to_packed()].into_iter().collect();
        for y in 0..32 {
            for x in 0..32 {
                let c = buf.get_pixel(x, y).unwrap();
                if c.a > 0 {
                    assert!(allowed.contains(&c.to_packed()));
                }
            }
        }
    }
}
