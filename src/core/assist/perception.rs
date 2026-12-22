//! Scene perception, connected-component analysis, morphological skeleton &
//! landmark extraction, layer-fit auditing, and diagnostic PNG rendering.
//!
//! Pure core module: no UI crates, no filesystem I/O, deterministic and
//! headless-testable.

use std::collections::VecDeque;

use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;
use crate::core::png_codec::encode_png;

const MAX_THINNING_ITERATIONS: usize = 128;
const MAX_FIT_SAMPLES: usize = 24;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

#[inline]
fn clamp_rect_to_buf(buf: &PixelBuffer, rect: Rect2i) -> Rect2i {
    let bounds = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    rect.intersection(bounds)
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
fn is_occupied(c: Color) -> bool {
    c.a > 0
}

// ---------------------------------------------------------------------------
// 1. Connected Components
// ---------------------------------------------------------------------------

/// Metadata for a single connected same-color pixel component.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ComponentInfo {
    pub id: u32,
    pub color: [u8; 4],
    pub pixel_count: usize,
    /// `[x, y, w, h]` bounding box in canvas coordinates.
    pub bbox: [i32; 4],
    /// `[cx, cy]` centroid in canvas coordinates.
    pub centroid: [f32; 2],
    pub touches_border: bool,
    pub is_enclosed: bool,
    /// Sorted unique 4-adjacent component IDs.
    pub neighbors: Vec<u32>,
}

/// Labeled component map covering `rect` (row-major, `0` = transparent).
#[derive(Clone, Debug)]
pub struct ComponentMap {
    pub rect: Rect2i,
    pub labels: Vec<u32>,
    pub components: Vec<ComponentInfo>,
}

impl ComponentMap {
    /// Returns canvas `(x, y)` coordinates of all pixels belonging to `id`.
    pub fn component_pixels(&self, id: u32) -> Vec<(i32, i32)> {
        if id == 0 || self.rect.is_empty() {
            return Vec::new();
        }
        let w = self.rect.w as usize;
        let h = self.rect.h as usize;
        let mut out = Vec::new();
        for ly in 0..h {
            let row_off = ly * w;
            let cy = self.rect.y + ly as i32;
            for lx in 0..w {
                if self.labels[row_off + lx] == id {
                    out.push((self.rect.x + lx as i32, cy));
                }
            }
        }
        out
    }
}

/// Segments non-transparent pixels within `rect` into connected same-color
/// components, classifying border contact, interior enclosure, and 4-adjacent
/// neighbors.
pub fn analyze_components(
    buf: &PixelBuffer,
    rect: Rect2i,
    eight_connected: bool,
) -> ComponentMap {
    let r = clamp_rect_to_buf(buf, rect);
    if r.is_empty() {
        return ComponentMap {
            rect: Rect2i::ZERO,
            labels: Vec::new(),
            components: Vec::new(),
        };
    }

    let w = r.w as usize;
    let h = r.h as usize;
    let total = w * h;

    // Cache pixels inside the clamped rect once.
    let mut pixels = vec![Color::TRANSPARENT; total];
    for ly in 0..h {
        let cy = (r.y + ly as i32) as usize;
        let row_off = ly * w;
        for lx in 0..w {
            let cx = (r.x + lx as i32) as usize;
            pixels[row_off + lx] = buf.get_pixel(cx, cy).unwrap_or(Color::TRANSPARENT);
        }
    }

    // Step 1: 4-connected flood-fill of exterior transparent pixels starting
    // from the rect boundary.
    let mut exterior_transparent = vec![false; total];
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

    for lx in 0..w {
        for &ly in &[0usize, h - 1] {
            let idx = ly * w + lx;
            if !exterior_transparent[idx] && !is_occupied(pixels[idx]) {
                exterior_transparent[idx] = true;
                queue.push_back((lx, ly));
            }
        }
    }
    for ly in 0..h {
        for &lx in &[0usize, w - 1] {
            let idx = ly * w + lx;
            if !exterior_transparent[idx] && !is_occupied(pixels[idx]) {
                exterior_transparent[idx] = true;
                queue.push_back((lx, ly));
            }
        }
    }

    const DIRS4: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    const DIRS8: [(isize, isize); 8] = [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ];

    while let Some((lx, ly)) = queue.pop_front() {
        for &(dx, dy) in &DIRS4 {
            let nx = lx as isize + dx;
            let ny = ly as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let nux = nx as usize;
                let nuy = ny as usize;
                let nidx = nuy * w + nux;
                if !exterior_transparent[nidx] && !is_occupied(pixels[nidx]) {
                    exterior_transparent[nidx] = true;
                    queue.push_back((nux, nuy));
                }
            }
        }
    }

    // Step 2: Connected-component labeling for occupied pixels with exact
    // RGBA equality.
    let mut labels = vec![0u32; total];
    let mut components: Vec<ComponentInfo> = Vec::new();
    let dirs: &[(isize, isize)] = if eight_connected { &DIRS8 } else { &DIRS4 };
    let mut next_id: u32 = 1;

    for ly in 0..h {
        for lx in 0..w {
            let start_idx = ly * w + lx;
            if labels[start_idx] != 0 || !is_occupied(pixels[start_idx]) {
                continue;
            }

            let target_color = pixels[start_idx];
            let target_packed = target_color.to_packed();
            let comp_id = next_id;
            next_id += 1;

            labels[start_idx] = comp_id;
            queue.clear();
            queue.push_back((lx, ly));

            let mut pixel_count: usize = 0;
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;
            let mut sum_x: f64 = 0.0;
            let mut sum_y: f64 = 0.0;
            let mut touches_border = false;
            let mut touches_exterior_transparent = false;

            while let Some((px, py)) = queue.pop_front() {
                let cx = r.x + px as i32;
                let cy = r.y + py as i32;
                pixel_count += 1;
                if cx < min_x {
                    min_x = cx;
                }
                if cx > max_x {
                    max_x = cx;
                }
                if cy < min_y {
                    min_y = cy;
                }
                if cy > max_y {
                    max_y = cy;
                }
                sum_x += cx as f64;
                sum_y += cy as f64;

                if px == 0 || py == 0 || px + 1 == w || py + 1 == h {
                    touches_border = true;
                }

                // Check 4-neighbors for exterior transparent contact.
                for &(dx, dy) in &DIRS4 {
                    let nx = px as isize + dx;
                    let ny = py as isize + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        let nidx = (ny as usize) * w + (nx as usize);
                        if exterior_transparent[nidx] {
                            touches_exterior_transparent = true;
                        }
                    }
                }

                // Expand component along chosen connectivity.
                for &(dx, dy) in dirs {
                    let nx = px as isize + dx;
                    let ny = py as isize + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        let nux = nx as usize;
                        let nuy = ny as usize;
                        let nidx = nuy * w + nux;
                        if labels[nidx] == 0 && pixels[nidx].to_packed() == target_packed {
                            labels[nidx] = comp_id;
                            queue.push_back((nux, nuy));
                        }
                    }
                }
            }

            let inv_count = 1.0 / (pixel_count as f64);
            components.push(ComponentInfo {
                id: comp_id,
                color: [
                    target_color.r,
                    target_color.g,
                    target_color.b,
                    target_color.a,
                ],
                pixel_count,
                bbox: [min_x, min_y, max_x - min_x + 1, max_y - min_y + 1],
                centroid: [(sum_x * inv_count) as f32, (sum_y * inv_count) as f32],
                touches_border,
                is_enclosed: !touches_border && !touches_exterior_transparent,
                neighbors: Vec::new(),
            });
        }
    }

    // Step 3: Collect sorted unique 4-adjacent neighbor IDs.
    for ly in 0..h {
        let row_off = ly * w;
        for lx in 0..w {
            let id = labels[row_off + lx];
            if id == 0 {
                continue;
            }
            if lx + 1 < w {
                let right_id = labels[row_off + lx + 1];
                if right_id != 0 && right_id != id {
                    components[(id - 1) as usize].neighbors.push(right_id);
                    components[(right_id - 1) as usize].neighbors.push(id);
                }
            }
            if ly + 1 < h {
                let down_id = labels[row_off + w + lx];
                if down_id != 0 && down_id != id {
                    components[(id - 1) as usize].neighbors.push(down_id);
                    components[(down_id - 1) as usize].neighbors.push(id);
                }
            }
        }
    }

    for comp in &mut components {
        comp.neighbors.sort_unstable();
        comp.neighbors.dedup();
    }

    ComponentMap {
        rect: r,
        labels,
        components,
    }
}

// ---------------------------------------------------------------------------
// 2. Skeleton & Anatomical/Structural Landmarks
// ---------------------------------------------------------------------------

/// A horizontal width constriction along the silhouette (e.g. neck, waist, joint).
#[derive(Clone, Debug, serde::Serialize)]
pub struct ConstrictionPoint {
    pub y: i32,
    pub width: i32,
    pub center_x: f32,
    pub kind_hint: String,
}

/// Silhouette metrics, Zhang-Suen morphological skeleton, and structural landmarks.
#[derive(Clone, Debug, serde::Serialize)]
pub struct SkeletonReport {
    pub silhouette_bbox: Option<[i32; 4]>,
    pub opaque_pixels: usize,
    pub center_of_mass: Option<[f32; 2]>,
    pub symmetry_axis_x: Option<f32>,
    pub symmetry_score: f32,
    pub skeleton_pixels: Vec<[i32; 2]>,
    pub endpoints: Vec<[i32; 2]>,
    pub junctions: Vec<[i32; 2]>,
    pub constrictions: Vec<ConstrictionPoint>,
}

/// Computes Zhang-Suen 8-neighbor statistics `(B, A, ring)`:
/// - `B`: count of non-zero 8-neighbors
/// - `A`: count of `0 -> 1` transitions in clockwise order `[p2..p9, p2]`
#[inline]
fn zhang_suen_neighbors(grid: &[u8], stride: usize, x: usize, y: usize) -> (u8, u8, [u8; 8]) {
    let p2 = grid[(y - 1) * stride + x];
    let p3 = grid[(y - 1) * stride + (x + 1)];
    let p4 = grid[y * stride + (x + 1)];
    let p5 = grid[(y + 1) * stride + (x + 1)];
    let p6 = grid[(y + 1) * stride + x];
    let p7 = grid[(y + 1) * stride + (x - 1)];
    let p8 = grid[y * stride + (x - 1)];
    let p9 = grid[(y - 1) * stride + (x - 1)];

    let ring = [p2, p3, p4, p5, p6, p7, p8, p9];
    let b = p2 + p3 + p4 + p5 + p6 + p7 + p8 + p9;
    let mut a = 0u8;
    for i in 0..8 {
        if ring[i] == 0 && ring[(i + 1) & 7] == 1 {
            a += 1;
        }
    }
    (b, a, ring)
}

/// Extracts silhouette statistics, symmetry, Zhang-Suen thinned skeleton,
/// endpoints/junctions, and horizontal constriction landmarks inside `rect`.
pub fn extract_skeleton_and_landmarks(buf: &PixelBuffer, rect: Rect2i) -> SkeletonReport {
    let r = clamp_rect_to_buf(buf, rect);
    if r.is_empty() {
        return SkeletonReport {
            silhouette_bbox: None,
            opaque_pixels: 0,
            center_of_mass: None,
            symmetry_axis_x: None,
            symmetry_score: 0.0,
            skeleton_pixels: Vec::new(),
            endpoints: Vec::new(),
            junctions: Vec::new(),
            constrictions: Vec::new(),
        };
    }

    let w = r.w as usize;
    let h = r.h as usize;

    // 1-pixel zero-padded binary mask for fast, branch-free neighbor reads.
    let pw = w + 2;
    let ph = h + 2;
    let mut orig_mask = vec![0u8; pw * ph];

    let mut opaque_pixels: usize = 0;
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut sum_x: f64 = 0.0;
    let mut sum_y: f64 = 0.0;

    for ly in 0..h {
        let cy = r.y + ly as i32;
        for lx in 0..w {
            let cx = r.x + lx as i32;
            if is_occupied(
                buf.get_pixel(cx as usize, cy as usize)
                    .unwrap_or(Color::TRANSPARENT),
            ) {
                orig_mask[(ly + 1) * pw + (lx + 1)] = 1;
                opaque_pixels += 1;
                if cx < min_x {
                    min_x = cx;
                }
                if cx > max_x {
                    max_x = cx;
                }
                if cy < min_y {
                    min_y = cy;
                }
                if cy > max_y {
                    max_y = cy;
                }
                sum_x += cx as f64;
                sum_y += cy as f64;
            }
        }
    }

    if opaque_pixels == 0 {
        return SkeletonReport {
            silhouette_bbox: None,
            opaque_pixels: 0,
            center_of_mass: None,
            symmetry_axis_x: None,
            symmetry_score: 0.0,
            skeleton_pixels: Vec::new(),
            endpoints: Vec::new(),
            junctions: Vec::new(),
            constrictions: Vec::new(),
        };
    }

    let bbox_w = max_x - min_x + 1;
    let bbox_h = max_y - min_y + 1;
    let silhouette_bbox = Some([min_x, min_y, bbox_w, bbox_h]);
    let center_of_mass = Some([
        (sum_x / opaque_pixels as f64) as f32,
        (sum_y / opaque_pixels as f64) as f32,
    ]);

    // Horizontal symmetry across the silhouette bounding box midline.
    let axis_x = min_x as f32 + (bbox_w as f32 - 1.0) * 0.5;
    let mut matched = 0usize;
    for ly in 0..h {
        let row_off = (ly + 1) * pw;
        for lx in 0..w {
            if orig_mask[row_off + lx + 1] == 0 {
                continue;
            }
            let cx = r.x + lx as i32;
            let mx = (2.0 * axis_x - cx as f32).round() as i32;
            let mlx = mx - r.x;
            if mlx >= 0 && (mlx as usize) < w && orig_mask[row_off + mlx as usize + 1] != 0 {
                matched += 1;
            }
        }
    }
    let symmetry_score = (matched as f32 / opaque_pixels as f32).clamp(0.0, 1.0);

    // Classic two-subiteration Zhang-Suen morphological thinning.
    let mut skel = orig_mask.clone();
    let mut to_remove: Vec<usize> = Vec::new();

    for _ in 0..MAX_THINNING_ITERATIONS {
        let mut changed = false;

        // Subiteration 1
        to_remove.clear();
        for py in 1..=h {
            let row_off = py * pw;
            for px in 1..=w {
                let idx = row_off + px;
                if skel[idx] == 0 {
                    continue;
                }
                let (b, a, [p2, _p3, p4, _p5, p6, _p7, p8, _p9]) =
                    zhang_suen_neighbors(&skel, pw, px, py);
                if (2..=6).contains(&b)
                    && a == 1
                    && (p2 & p4 & p6) == 0
                    && (p4 & p6 & p8) == 0
                {
                    to_remove.push(idx);
                }
            }
        }
        if !to_remove.is_empty() {
            changed = true;
            for &idx in &to_remove {
                skel[idx] = 0;
            }
        }

        // Subiteration 2
        to_remove.clear();
        for py in 1..=h {
            let row_off = py * pw;
            for px in 1..=w {
                let idx = row_off + px;
                if skel[idx] == 0 {
                    continue;
                }
                let (b, a, [p2, _p3, p4, _p5, p6, _p7, p8, _p9]) =
                    zhang_suen_neighbors(&skel, pw, px, py);
                if (2..=6).contains(&b)
                    && a == 1
                    && (p2 & p4 & p8) == 0
                    && (p2 & p6 & p8) == 0
                {
                    to_remove.push(idx);
                }
            }
        }
        if !to_remove.is_empty() {
            changed = true;
            for &idx in &to_remove {
                skel[idx] = 0;
            }
        }

        if !changed {
            break;
        }
    }

    // Collect skeleton pixels, endpoints, and junctions.
    let mut skeleton_pixels = Vec::new();
    let mut endpoints = Vec::new();
    let mut junctions = Vec::new();

    for py in 1..=h {
        let row_off = py * pw;
        let cy = r.y + (py - 1) as i32;
        for px in 1..=w {
            if skel[row_off + px] == 0 {
                continue;
            }
            let cx = r.x + (px - 1) as i32;
            skeleton_pixels.push([cx, cy]);

            let (b, a, _) = zhang_suen_neighbors(&skel, pw, px, py);
            if b == 1 {
                endpoints.push([cx, cy]);
            } else if b >= 3 && a >= 3 {
                junctions.push([cx, cy]);
            }
        }
    }

    // Horizontal span constrictions within the silhouette's vertical extent.
    let sh = bbox_h as usize;
    let mut raw_width = vec![0i32; sh];
    let mut row_center_x = vec![axis_x; sh];

    for ry in 0..sh {
        let cy = min_y + ry as i32;
        let ly = (cy - r.y) as usize;
        let row_off = (ly + 1) * pw;
        let mut lx_min = None;
        let mut lx_max = None;
        for lx in 0..w {
            if orig_mask[row_off + lx + 1] != 0 {
                let cx = r.x + lx as i32;
                if lx_min.is_none() {
                    lx_min = Some(cx);
                }
                lx_max = Some(cx);
            }
        }
        if let (Some(x0), Some(x1)) = (lx_min, lx_max) {
            raw_width[ry] = x1 - x0 + 1;
            row_center_x[ry] = (x0 + x1) as f32 * 0.5;
        }
    }

    // 3-row moving average smoothing.
    let mut smoothed = vec![0.0f32; sh];
    for ry in 0..sh {
        let prev = raw_width[ry.saturating_sub(1)] as f32;
        let curr = raw_width[ry] as f32;
        let next = raw_width[(ry + 1).min(sh - 1)] as f32;
        smoothed[ry] = (prev + curr + next) / 3.0;
    }

    let mut constrictions: Vec<ConstrictionPoint> = Vec::new();
    if sh >= 7 {
        let mut candidates: Vec<usize> = Vec::new();
        for ry in 3..(sh - 3) {
            if raw_width[ry] <= 0 {
                continue;
            }
            let s = smoothed[ry];
            if s > smoothed[ry - 1] || s > smoothed[ry + 1] {
                continue;
            }

            let mut above_max = 0.0f32;
            for d in 3..=6 {
                if ry >= d {
                    above_max = above_max.max(smoothed[ry - d]);
                }
            }
            let mut below_max = 0.0f32;
            for d in 3..=6 {
                if ry + d < sh {
                    below_max = below_max.max(smoothed[ry + d]);
                }
            }

            if above_max - s >= 2.0 && below_max - s >= 2.0 {
                candidates.push(ry);
            }
        }

        // Collapse contiguous or near-adjacent candidate rows (gap <= 2 rows)
        // into their deepest single row.
        let mut i = 0;
        while i < candidates.len() {
            let mut j = i;
            while j + 1 < candidates.len() && candidates[j + 1] <= candidates[j] + 2 {
                j += 1;
            }
            let mut best = candidates[i];
            for &ry in &candidates[i..=j] {
                if raw_width[ry] < raw_width[best]
                    || (raw_width[ry] == raw_width[best] && smoothed[ry] < smoothed[best])
                {
                    best = ry;
                }
            }
            let frac = best as f32 / sh as f32;
            let kind_hint = if frac < 1.0 / 3.0 {
                "neck_or_upper"
            } else if frac < 2.0 / 3.0 {
                "waist_or_mid"
            } else {
                "lower_joint"
            };
            constrictions.push(ConstrictionPoint {
                y: min_y + best as i32,
                width: raw_width[best],
                center_x: row_center_x[best],
                kind_hint: kind_hint.to_string(),
            });
            i = j + 1;
        }
    }

    SkeletonReport {
        silhouette_bbox,
        opaque_pixels,
        center_of_mass,
        symmetry_axis_x: Some(axis_x),
        symmetry_score,
        skeleton_pixels,
        endpoints,
        junctions,
        constrictions,
    }
}

// ---------------------------------------------------------------------------
// 3. Layer Fit Audit
// ---------------------------------------------------------------------------

/// Alignment and boundary-fit audit between a subject layer and a reference
/// layer (plus an optional forbidden-overlap mask).
#[derive(Clone, Debug, serde::Serialize)]
pub struct LayerFitReport {
    pub overlap_pixels: usize,
    pub overhang_pixels: usize,
    pub max_overhang_dist: i32,
    pub overhang_samples: Vec<[i32; 2]>,
    pub gap_pixels: usize,
    pub gap_samples: Vec<[i32; 2]>,
    pub forbidden_overlap_pixels: usize,
    pub forbidden_samples: Vec<[i32; 2]>,
}

/// Audits how well `subject` fits onto `reference` within `rect`.
///
/// - `overhang_pixels`: pixels opaque in `subject` but transparent in `reference`.
/// - `max_overhang_dist`: maximum 4-connected Manhattan distance from any
///   overhanging pixel to the nearest opaque `reference` pixel (0 if `reference`
///   has no opaque pixels inside `rect`).
/// - `gap_pixels`: transparent pixels (in both `subject` and `reference`) whose
///   4-neighborhood contains both an opaque `subject` pixel and an opaque
///   `reference` pixel.
/// - `forbidden_overlap_pixels`: pixels opaque in both `subject` and `forbid_mask`.
pub fn audit_layer_fit(
    subject: &PixelBuffer,
    reference: &PixelBuffer,
    rect: Rect2i,
    forbid_mask: Option<&PixelBuffer>,
) -> LayerFitReport {
    let max_w = subject.width().max(reference.width()) as i32;
    let max_h = subject.height().max(reference.height()) as i32;
    let r = rect.intersection(Rect2i::new(0, 0, max_w, max_h));

    if r.is_empty() {
        return LayerFitReport {
            overlap_pixels: 0,
            overhang_pixels: 0,
            max_overhang_dist: 0,
            overhang_samples: Vec::new(),
            gap_pixels: 0,
            gap_samples: Vec::new(),
            forbidden_overlap_pixels: 0,
            forbidden_samples: Vec::new(),
        };
    }

    let w = r.w as usize;
    let h = r.h as usize;
    let total = w * h;

    let mut subj = vec![false; total];
    let mut refr = vec![false; total];
    let mut dist = vec![-1i32; total];
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

    for ly in 0..h {
        let cy = r.y + ly as i32;
        let row_off = ly * w;
        for lx in 0..w {
            let cx = r.x + lx as i32;
            let idx = row_off + lx;
            subj[idx] = is_occupied(pixel_at(subject, cx, cy));
            if is_occupied(pixel_at(reference, cx, cy)) {
                refr[idx] = true;
                dist[idx] = 0;
                queue.push_back((lx, ly));
            }
        }
    }

    // Multi-source 4-connected BFS distance transform from `reference` opaque pixels.
    const DIRS4: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    while let Some((lx, ly)) = queue.pop_front() {
        let next_d = dist[ly * w + lx] + 1;
        for &(dx, dy) in &DIRS4 {
            let nx = lx as isize + dx;
            let ny = ly as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let nux = nx as usize;
                let nuy = ny as usize;
                let nidx = nuy * w + nux;
                if dist[nidx] == -1 {
                    dist[nidx] = next_d;
                    queue.push_back((nux, nuy));
                }
            }
        }
    }

    let mut overlap_pixels = 0usize;
    let mut overhang_pixels = 0usize;
    let mut max_overhang_dist = 0i32;
    let mut overhang_samples = Vec::new();
    let mut gap_pixels = 0usize;
    let mut gap_samples = Vec::new();
    let mut forbidden_overlap_pixels = 0usize;
    let mut forbidden_samples = Vec::new();

    for ly in 0..h {
        let cy = r.y + ly as i32;
        let row_off = ly * w;
        for lx in 0..w {
            let cx = r.x + lx as i32;
            let idx = row_off + lx;
            let s = subj[idx];
            let f = refr[idx];

            if s && f {
                overlap_pixels += 1;
            } else if s && !f {
                overhang_pixels += 1;
                if dist[idx] > max_overhang_dist {
                    max_overhang_dist = dist[idx];
                }
                if overhang_samples.len() < MAX_FIT_SAMPLES {
                    overhang_samples.push([cx, cy]);
                }
            } else if !s && !f {
                let mut adj_subj = false;
                let mut adj_refr = false;
                for &(dx, dy) in &DIRS4 {
                    let nx = lx as isize + dx;
                    let ny = ly as isize + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        let nidx = (ny as usize) * w + (nx as usize);
                        if subj[nidx] {
                            adj_subj = true;
                        }
                        if refr[nidx] {
                            adj_refr = true;
                        }
                    }
                }
                if adj_subj && adj_refr {
                    gap_pixels += 1;
                    if gap_samples.len() < MAX_FIT_SAMPLES {
                        gap_samples.push([cx, cy]);
                    }
                }
            }

            if s {
                if let Some(forbid) = forbid_mask {
                    if is_occupied(pixel_at(forbid, cx, cy)) {
                        forbidden_overlap_pixels += 1;
                        if forbidden_samples.len() < MAX_FIT_SAMPLES {
                            forbidden_samples.push([cx, cy]);
                        }
                    }
                }
            }
        }
    }

    LayerFitReport {
        overlap_pixels,
        overhang_pixels,
        max_overhang_dist,
        overhang_samples,
        gap_pixels,
        gap_samples,
        forbidden_overlap_pixels,
        forbidden_samples,
    }
}

// ---------------------------------------------------------------------------
// 4. Diagnostic PNG Renderer
// ---------------------------------------------------------------------------

/// Pixel-art lint marker coordinates (in canvas coordinates) to highlight on
/// the diagnostic render.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticMarkers {
    pub orphans: Vec<(i32, i32)>,
    pub pinholes: Vec<(i32, i32)>,
    pub doubles: Vec<(i32, i32)>,
    pub jaggies: Vec<(i32, i32)>,
}

/// Configuration for [`render_diagnostic_png`].
#[derive(Clone, Debug)]
pub struct DiagnosticPngOptions {
    pub scale: usize,
    pub checkerboard: bool,
    pub grid: bool,
    pub show_rulers: bool,
    pub show_component_boxes: bool,
    pub markers: DiagnosticMarkers,
}

impl Default for DiagnosticPngOptions {
    fn default() -> Self {
        Self {
            scale: 6,
            checkerboard: true,
            grid: true,
            show_rulers: true,
            show_component_boxes: false,
            markers: DiagnosticMarkers::default(),
        }
    }
}

/// Embedded 3x5 bitmap glyphs for `'0'..='9'` and `'-'` (3 bits per row, MSB left).
fn glyph_3x5(ch: char) -> Option<[u8; 5]> {
    match ch {
        '0' => Some([0b111, 0b101, 0b101, 0b101, 0b111]),
        '1' => Some([0b010, 0b110, 0b010, 0b010, 0b111]),
        '2' => Some([0b111, 0b001, 0b111, 0b100, 0b111]),
        '3' => Some([0b111, 0b001, 0b111, 0b001, 0b111]),
        '4' => Some([0b101, 0b101, 0b111, 0b001, 0b001]),
        '5' => Some([0b111, 0b100, 0b111, 0b001, 0b111]),
        '6' => Some([0b111, 0b100, 0b111, 0b101, 0b111]),
        '7' => Some([0b111, 0b001, 0b001, 0b010, 0b010]),
        '8' => Some([0b111, 0b101, 0b111, 0b101, 0b111]),
        '9' => Some([0b111, 0b101, 0b111, 0b001, 0b111]),
        '-' => Some([0b000, 0b000, 0b111, 0b000, 0b000]),
        _ => None,
    }
}

#[inline]
fn set_rgba(rgba: &mut [u8], w: usize, h: usize, x: usize, y: usize, color: [u8; 4]) {
    if x >= w || y >= h {
        return;
    }
    let off = (y * w + x) * 4;
    rgba[off] = color[0];
    rgba[off + 1] = color[1];
    rgba[off + 2] = color[2];
    rgba[off + 3] = color[3];
}

#[inline]
fn blend_rgba(rgba: &mut [u8], w: usize, h: usize, x: usize, y: usize, src: [u8; 4]) {
    if x >= w || y >= h || src[3] == 0 {
        return;
    }
    let off = (y * w + x) * 4;
    if src[3] == 255 {
        rgba[off] = src[0];
        rgba[off + 1] = src[1];
        rgba[off + 2] = src[2];
        rgba[off + 3] = 255;
        return;
    }
    let sa = src[3] as f32 / 255.0;
    let da = rgba[off + 3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return;
    }
    for c in 0..3 {
        let sc = src[c] as f32 / 255.0;
        let dc = rgba[off + c] as f32 / 255.0;
        let out_c = (sc * sa + dc * da * (1.0 - sa)) / out_a;
        rgba[off + c] = (out_c.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    rgba[off + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
}

fn draw_rect_outline(
    rgba: &mut [u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    rw: usize,
    rh: usize,
    color: [u8; 4],
) {
    if rw == 0 || rh == 0 {
        return;
    }
    let x1 = x0 + rw - 1;
    let y1 = y0 + rh - 1;
    for x in x0..=x1 {
        blend_rgba(rgba, w, h, x, y0, color);
        if y1 != y0 {
            blend_rgba(rgba, w, h, x, y1, color);
        }
    }
    if rh > 2 {
        for y in (y0 + 1)..y1 {
            blend_rgba(rgba, w, h, x0, y, color);
            if x1 != x0 {
                blend_rgba(rgba, w, h, x1, y, color);
            }
        }
    }
}

fn draw_text_3x5(
    rgba: &mut [u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    text: &str,
    color: [u8; 4],
) {
    let mut cursor_x = x0;
    for ch in text.chars() {
        if let Some(rows) = glyph_3x5(ch) {
            for (ry, &bits) in rows.iter().enumerate() {
                for rx in 0..3 {
                    if (bits & (1 << (2 - rx))) != 0 {
                        set_rgba(rgba, w, h, cursor_x + rx, y0 + ry, color);
                    }
                }
            }
            cursor_x += 4;
        }
    }
}

/// Renders an upscaled diagnostic PNG of `buf` within `rect`, with optional
/// coordinate rulers, checkerboard backdrop, pixel grid, component bounding
/// boxes, and color-coded lint markers.
///
/// Maximum output pixel count for `render_diagnostic_png` (4096x4096 = 64 MiB RGBA).
pub const MAX_DIAGNOSTIC_OUTPUT_PIXELS: usize = 16_777_216;

/// Returns `(output_width, output_height, png_bytes)`.
pub fn render_diagnostic_png(
    buf: &PixelBuffer,
    rect: Rect2i,
    opts: &DiagnosticPngOptions,
) -> Result<(usize, usize, Vec<u8>), String> {
    let r = clamp_rect_to_buf(buf, rect);
    if r.is_empty() {
        return Err("diagnostic render rect is empty".to_string());
    }

    let rw = r.w as usize;
    let rh = r.h as usize;
    let src_pixels = rw
        .checked_mul(rh)
        .ok_or_else(|| "diagnostic image size overflow".to_string())?;
    if src_pixels > MAX_DIAGNOSTIC_OUTPUT_PIXELS {
        return Err(format!(
            "diagnostic region ({rw}x{rh}) exceeds maximum output pixel budget ({MAX_DIAGNOSTIC_OUTPUT_PIXELS})"
        ));
    }
    let max_scale_sq = MAX_DIAGNOSTIC_OUTPUT_PIXELS / src_pixels;
    let mut max_scale = (max_scale_sq as f64).sqrt().floor() as usize;
    while (max_scale + 1).saturating_mul(max_scale + 1) <= max_scale_sq {
        max_scale += 1;
    }
    while max_scale > 1 && max_scale.saturating_mul(max_scale) > max_scale_sq {
        max_scale -= 1;
    }
    let scale = opts.scale.max(1).min(max_scale.max(1));

    let (left_margin, top_margin) = if opts.show_rulers {
        (26usize, 16usize)
    } else {
        (0usize, 0usize)
    };

    let canvas_w = rw
        .checked_mul(scale)
        .ok_or_else(|| "diagnostic image width overflow".to_string())?;
    let canvas_h = rh
        .checked_mul(scale)
        .ok_or_else(|| "diagnostic image height overflow".to_string())?;
    let out_w = left_margin
        .checked_add(canvas_w)
        .ok_or_else(|| "diagnostic image width overflow".to_string())?;
    let out_h = top_margin
        .checked_add(canvas_h)
        .ok_or_else(|| "diagnostic image height overflow".to_string())?;
    let byte_len = out_w
        .checked_mul(out_h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "diagnostic image buffer size overflow".to_string())?;

    const RULER_BG: [u8; 4] = [0x1b, 0x1f, 0x27, 0xff];
    const RULER_BORDER: [u8; 4] = [0x47, 0x55, 0x69, 0xff];
    const RULER_TICK_MINOR: [u8; 4] = [0x64, 0x74, 0x8b, 0xff];
    const RULER_TICK_MAJOR: [u8; 4] = [0x94, 0xa3, 0xb8, 0xff];
    const RULER_TEXT: [u8; 4] = [0xcb, 0xd5, 0xe1, 0xff];
    const CHECKER_A: [u8; 4] = [0x2e, 0x34, 0x40, 0xff];
    const CHECKER_B: [u8; 4] = [0x24, 0x29, 0x33, 0xff];
    const GRID_COLOR: [u8; 4] = [0x00, 0x00, 0x00, 0x40];
    const COMP_BOX_COLOR: [u8; 4] = [0x38, 0xbd, 0xf8, 0xcc];
    const ORPHAN_COLOR: [u8; 4] = [0xf4, 0x3f, 0x5e, 0xff];
    const PINHOLE_COLOR: [u8; 4] = [0x06, 0xb6, 0xd4, 0xff];
    const DOUBLE_COLOR: [u8; 4] = [0xf5, 0x9e, 0x0b, 0xff];
    const JAGGY_COLOR: [u8; 4] = [0x84, 0xcc, 0x16, 0xff];

    let mut rgba = vec![0u8; byte_len];

    // Fill ruler regions with dark slate background.
    if opts.show_rulers {
        for y in 0..out_h {
            for x in 0..out_w {
                if x < left_margin || y < top_margin {
                    set_rgba(&mut rgba, out_w, out_h, x, y, RULER_BG);
                }
            }
        }
    }

    // Draw checkerboard (optional) + nearest-neighbor upscaled canvas pixels.
    for ly in 0..rh {
        let cy = (r.y + ly as i32) as usize;
        let py0 = top_margin + ly * scale;
        for lx in 0..rw {
            let cx = (r.x + lx as i32) as usize;
            let px0 = left_margin + lx * scale;

            let bg = if opts.checkerboard {
                if (lx + ly) % 2 == 0 {
                    CHECKER_A
                } else {
                    CHECKER_B
                }
            } else {
                [0, 0, 0, 0]
            };

            let src = buf.get_pixel(cx, cy).unwrap_or(Color::TRANSPARENT);
            let src_arr = [src.r, src.g, src.b, src.a];

            for dy in 0..scale {
                let py = py0 + dy;
                for dx in 0..scale {
                    let px = px0 + dx;
                    set_rgba(&mut rgba, out_w, out_h, px, py, bg);
                    if src.a > 0 {
                        blend_rgba(&mut rgba, out_w, out_h, px, py, src_arr);
                    }
                }
            }
        }
    }

    // Subtle 1px pixel grid when `scale >= 4`.
    if opts.grid && scale >= 4 {
        for lx in 1..rw {
            let x = left_margin + lx * scale;
            for y in top_margin..out_h {
                blend_rgba(&mut rgba, out_w, out_h, x, y, GRID_COLOR);
            }
        }
        for ly in 1..rh {
            let y = top_margin + ly * scale;
            for x in left_margin..out_w {
                blend_rgba(&mut rgba, out_w, out_h, x, y, GRID_COLOR);
            }
        }
    }

    // Coordinate rulers with 1px ticks and crisp 3x5 bitmap labels.
    if opts.show_rulers {
        for x in left_margin..out_w {
            set_rgba(&mut rgba, out_w, out_h, x, top_margin - 1, RULER_BORDER);
        }
        for y in top_margin..out_h {
            set_rgba(&mut rgba, out_w, out_h, left_margin - 1, y, RULER_BORDER);
        }

        let tick_step: i32 = if scale >= 5 { 4 } else { 8 };

        // Top (X) ruler
        for lx in 0..rw {
            let cx = r.x + lx as i32;
            let px = left_margin + lx * scale;
            let is_major = cx.rem_euclid(tick_step) == 0;
            let tick_h = if is_major { 4 } else { 2 };
            let tick_col = if is_major {
                RULER_TICK_MAJOR
            } else {
                RULER_TICK_MINOR
            };
            for ty in (top_margin - 1 - tick_h)..(top_margin - 1) {
                set_rgba(&mut rgba, out_w, out_h, px, ty, tick_col);
            }
            if is_major {
                let label = cx.to_string();
                draw_text_3x5(&mut rgba, out_w, out_h, px + 1, 3, &label, RULER_TEXT);
            }
        }

        // Left (Y) ruler
        for ly in 0..rh {
            let cy = r.y + ly as i32;
            let py = top_margin + ly * scale;
            let is_major = cy.rem_euclid(tick_step) == 0;
            let tick_w = if is_major { 4 } else { 2 };
            let tick_col = if is_major {
                RULER_TICK_MAJOR
            } else {
                RULER_TICK_MINOR
            };
            for tx in (left_margin - 1 - tick_w)..(left_margin - 1) {
                set_rgba(&mut rgba, out_w, out_h, tx, py, tick_col);
            }
            if is_major {
                let label = cy.to_string();
                let text_w = label.len() * 4 - 1;
                let tx = (left_margin - 6).saturating_sub(text_w);
                draw_text_3x5(&mut rgba, out_w, out_h, tx, py + 1, &label, RULER_TEXT);
            }
        }
    }

    // Optional component bounding boxes.
    if opts.show_component_boxes {
        let cmap = analyze_components(buf, r, false);
        for comp in &cmap.components {
            let x0 = left_margin + (comp.bbox[0] - r.x) as usize * scale;
            let y0 = top_margin + (comp.bbox[1] - r.y) as usize * scale;
            let bw = comp.bbox[2] as usize * scale;
            let bh = comp.bbox[3] as usize * scale;
            draw_rect_outline(&mut rgba, out_w, out_h, x0, y0, bw, bh, COMP_BOX_COLOR);
        }
    }

    // Bright 1px inner-cell marker borders.
    let marker_sets: [(&[(i32, i32)], [u8; 4]); 4] = [
        (&opts.markers.orphans, ORPHAN_COLOR),
        (&opts.markers.pinholes, PINHOLE_COLOR),
        (&opts.markers.doubles, DOUBLE_COLOR),
        (&opts.markers.jaggies, JAGGY_COLOR),
    ];
    for &(coords, color) in &marker_sets {
        for &(mx, my) in coords {
            if !r.contains(mx, my) {
                continue;
            }
            let x0 = left_margin + (mx - r.x) as usize * scale;
            let y0 = top_margin + (my - r.y) as usize * scale;
            draw_rect_outline(&mut rgba, out_w, out_h, x0, y0, scale, scale, color);
        }
    }

    let png_bytes = encode_png(out_w, out_h, &rgba).map_err(|e| e.to_string())?;
    Ok((out_w, out_h, png_bytes))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::png_codec::decode_png;

    fn fill_rect(buf: &mut PixelBuffer, x: usize, y: usize, w: usize, h: usize, c: Color) {
        for py in y..(y + h) {
            for px in x..(x + w) {
                buf.set_pixel(px, py, c);
            }
        }
    }

    #[test]
    fn empty_rect_handling() {
        let buf = PixelBuffer::new(16, 16);
        let empty = Rect2i::new(4, 4, 0, 0);
        let oob = Rect2i::new(32, 32, 8, 8);

        for r in [empty, oob] {
            let cmap = analyze_components(&buf, r, false);
            assert!(cmap.components.is_empty());
            assert!(cmap.labels.is_empty());
            assert!(cmap.component_pixels(1).is_empty());

            let skel = extract_skeleton_and_landmarks(&buf, r);
            assert_eq!(skel.opaque_pixels, 0);
            assert!(skel.silhouette_bbox.is_none());
            assert!(skel.center_of_mass.is_none());
            assert!(skel.skeleton_pixels.is_empty());
            assert!(skel.constrictions.is_empty());

            let fit = audit_layer_fit(&buf, &buf, r, None);
            assert_eq!(fit.overlap_pixels, 0);
            assert_eq!(fit.overhang_pixels, 0);
            assert_eq!(fit.gap_pixels, 0);

            assert!(render_diagnostic_png(&buf, r, &DiagnosticPngOptions::default()).is_err());
        }
    }

    #[test]
    fn enclosed_eye_component_detection() {
        let mut buf = PixelBuffer::new(16, 16);
        let skin = Color::rgb(220, 180, 140);
        let eye = Color::rgb(20, 25, 45);
        let dot = Color::rgb(255, 40, 40);

        // Head block inside canvas (does not touch border)
        fill_rect(&mut buf, 3, 3, 10, 10, skin);
        // Enclosed 2x2 eye completely surrounded by skin
        fill_rect(&mut buf, 6, 6, 2, 2, eye);
        // Separate floating dot touching top-left border
        buf.set_pixel(0, 0, dot);

        let cmap = analyze_components(&buf, Rect2i::new(0, 0, 16, 16), false);
        assert_eq!(cmap.components.len(), 3);

        let eye_comp = cmap
            .components
            .iter()
            .find(|c| c.color == [20, 25, 45, 255])
            .expect("eye component");
        let skin_comp = cmap
            .components
            .iter()
            .find(|c| c.color == [220, 180, 140, 255])
            .expect("skin component");
        let dot_comp = cmap
            .components
            .iter()
            .find(|c| c.color == [255, 40, 40, 255])
            .expect("dot component");

        assert!(eye_comp.is_enclosed);
        assert!(!eye_comp.touches_border);
        assert_eq!(eye_comp.pixel_count, 4);
        assert_eq!(eye_comp.bbox, [6, 6, 2, 2]);
        assert_eq!(eye_comp.neighbors, vec![skin_comp.id]);

        let eye_pixels = cmap.component_pixels(eye_comp.id);
        assert_eq!(eye_pixels, vec![(6, 6), (7, 6), (6, 7), (7, 7)]);

        assert!(!skin_comp.is_enclosed);
        assert!(!skin_comp.touches_border);
        assert_eq!(skin_comp.neighbors, vec![eye_comp.id]);

        assert!(dot_comp.touches_border);
        assert!(!dot_comp.is_enclosed);
        assert!(dot_comp.neighbors.is_empty());
    }

    #[test]
    fn eight_connected_merges_diagonals() {
        let mut buf = PixelBuffer::new(8, 8);
        let c = Color::rgb(10, 200, 100);
        buf.set_pixel(2, 2, c);
        buf.set_pixel(3, 3, c);

        let c4 = analyze_components(&buf, Rect2i::new(0, 0, 8, 8), false);
        let c8 = analyze_components(&buf, Rect2i::new(0, 0, 8, 8), true);
        assert_eq!(c4.components.len(), 2);
        assert_eq!(c8.components.len(), 1);
        assert_eq!(c8.components[0].pixel_count, 2);
    }

    #[test]
    fn skeleton_and_humanoid_constrictions() {
        let mut buf = PixelBuffer::new(32, 36);
        let body = Color::rgb(180, 180, 190);

        // Symmetric humanoid silhouette centered at x = 15.5
        // Head: y=2..10, width 8 (x=12..20)
        fill_rect(&mut buf, 12, 2, 8, 8, body);
        // Neck: y=10..12, width 4 (x=14..18)
        fill_rect(&mut buf, 14, 10, 4, 2, body);
        // Shoulders/chest: y=12..18, width 14 (x=9..23)
        fill_rect(&mut buf, 9, 12, 14, 6, body);
        // Waist: y=18..20, width 6 (x=13..19)
        fill_rect(&mut buf, 13, 18, 6, 2, body);
        // Hips: y=20..25, width 12 (x=10..22)
        fill_rect(&mut buf, 10, 20, 12, 5, body);
        // Legs: y=25..34, two 4px legs separated by 2px gap
        fill_rect(&mut buf, 11, 25, 4, 9, body);
        fill_rect(&mut buf, 17, 25, 4, 9, body);

        let report = extract_skeleton_and_landmarks(&buf, Rect2i::new(0, 0, 32, 36));
        assert!(report.opaque_pixels > 100);
        assert_eq!(report.silhouette_bbox, Some([9, 2, 14, 32]));
        assert!(report.center_of_mass.is_some());
        assert!(
            report.symmetry_score >= 0.99,
            "expected symmetric humanoid, got {}",
            report.symmetry_score
        );
        assert!(!report.skeleton_pixels.is_empty());
        assert!(
            report.skeleton_pixels.len() < report.opaque_pixels / 2,
            "skeleton should be significantly thinner than silhouette"
        );
        assert!(!report.endpoints.is_empty());

        let has_neck = report
            .constrictions
            .iter()
            .any(|c| c.kind_hint == "neck_or_upper" && (9..=12).contains(&c.y) && c.width == 4);
        let has_waist = report
            .constrictions
            .iter()
            .any(|c| c.kind_hint == "waist_or_mid" && (17..=20).contains(&c.y) && c.width == 6);
        assert!(
            has_neck,
            "expected neck constriction, got {:?}",
            report.constrictions
        );
        assert!(
            has_waist,
            "expected waist constriction, got {:?}",
            report.constrictions
        );
    }

    #[test]
    fn skeleton_detects_junction_on_cross() {
        let mut buf = PixelBuffer::new(15, 15);
        let c = Color::WHITE;
        // Thin 1px cross centered at (7, 7)
        for i in 2..=12 {
            buf.set_pixel(i, 7, c);
            buf.set_pixel(7, i, c);
        }
        let report = extract_skeleton_and_landmarks(&buf, Rect2i::new(0, 0, 15, 15));
        assert!(
            report.junctions.contains(&[7, 7]),
            "expected junction at [7, 7], got {:?}",
            report.junctions
        );
        assert_eq!(report.endpoints.len(), 4);
    }

    #[test]
    fn layer_fit_audit_metrics() {
        let mut reference = PixelBuffer::new(16, 16);
        let mut subject = PixelBuffer::new(16, 16);
        let mut forbid = PixelBuffer::new(16, 16);

        // Reference body: x=4..10, y=4..10
        fill_rect(&mut reference, 4, 4, 6, 6, Color::rgb(120, 120, 120));
        // Subject overlaps x=6..10, y=5..8 (12px) and overhangs x=10..13, y=5..8 (9px, max dist 3)
        fill_rect(&mut subject, 6, 5, 7, 3, Color::rgb(40, 120, 220));
        // Extra detached subject pixel at (2, 6) leaving a 1px gap at (3, 6) next to reference (4, 6)
        subject.set_pixel(2, 6, Color::rgb(40, 120, 220));
        // Forbidden region covering x=6..8, y=5..7 (4px overlap with subject)
        fill_rect(&mut forbid, 6, 5, 2, 2, Color::rgb(255, 0, 0));

        let fit = audit_layer_fit(&subject, &reference, Rect2i::new(0, 0, 16, 16), Some(&forbid));
        assert_eq!(fit.overlap_pixels, 12);
        assert_eq!(fit.overhang_pixels, 10);
        assert_eq!(fit.max_overhang_dist, 3);
        assert_eq!(fit.forbidden_overlap_pixels, 4);
        assert!(fit.gap_pixels >= 1);
        assert!(fit.gap_samples.contains(&[3, 6]));
        assert!(fit.overhang_samples.len() <= MAX_FIT_SAMPLES);
    }

    #[test]
    fn diagnostic_png_renders_and_decodes() {
        let mut buf = PixelBuffer::new(12, 12);
        fill_rect(&mut buf, 2, 2, 8, 8, Color::rgb(90, 160, 230));
        fill_rect(&mut buf, 4, 4, 2, 2, Color::rgb(250, 220, 80));

        let opts = DiagnosticPngOptions {
            scale: 6,
            checkerboard: true,
            grid: true,
            show_rulers: true,
            show_component_boxes: true,
            markers: DiagnosticMarkers {
                orphans: vec![(1, 1)],
                pinholes: vec![(5, 5)],
                doubles: vec![(2, 2)],
                jaggies: vec![(9, 9)],
            },
        };

        let (w, h, bytes) =
            render_diagnostic_png(&buf, Rect2i::new(0, 0, 12, 12), &opts).expect("png encode");
        assert_eq!(w, 26 + 12 * 6);
        assert_eq!(h, 16 + 12 * 6);

        let decoded = decode_png(&bytes).expect("png decode");
        assert_eq!(decoded.width, w);
        assert_eq!(decoded.height, h);
        assert_eq!(decoded.rgba.len(), w * h * 4);

        // Also verify no-ruler mode dimensions
        let no_ruler_opts = DiagnosticPngOptions {
            scale: 4,
            show_rulers: false,
            ..DiagnosticPngOptions::default()
        };
        let (w2, h2, bytes2) =
            render_diagnostic_png(&buf, Rect2i::new(2, 2, 8, 8), &no_ruler_opts)
                .expect("png encode no rulers");
        assert_eq!(w2, 32);
        assert_eq!(h2, 32);
        let decoded2 = decode_png(&bytes2).expect("png decode no rulers");
        assert_eq!(decoded2.width, 32);
        assert_eq!(decoded2.height, 32);
    }

    #[test]
    fn diagnostic_png_clamps_extreme_scale_to_pixel_budget() {
        let buf = PixelBuffer::new(2048, 2048);
        let opts = DiagnosticPngOptions {
            scale: 16,
            show_rulers: false,
            checkerboard: false,
            grid: false,
            show_component_boxes: false,
            markers: DiagnosticMarkers::default(),
        };
        let (w, h, _bytes) =
            render_diagnostic_png(&buf, Rect2i::new(0, 0, 2048, 2048), &opts)
                .expect("should clamp scale to 2 to fit 16M pixels");
        assert_eq!(w, 4096);
        assert_eq!(h, 4096);
    }
}
