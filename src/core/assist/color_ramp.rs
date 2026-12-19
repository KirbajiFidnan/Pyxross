//! Perceptual OKLab color space math, palette matching, and hue-shifted pixel-art ramp synthesis.

use std::collections::HashSet;
use std::f32::consts::PI;

use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;

/// Convert sRGB 8-bit channel to linear light in `0.0..=1.0`.
#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    let x = v as f32 / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert linear light in `0.0..=1.0` to sRGB 8-bit channel.
#[inline]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let x = v.clamp(0.0, 1.0);
    let s = if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Convert an RGBA8 color to Ottosson OKLab `[L, a, b]`.
pub fn color_to_oklab(c: Color) -> [f32; 3] {
    let r = srgb_u8_to_linear(c.r);
    let g = srgb_u8_to_linear(c.g);
    let b = srgb_u8_to_linear(c.b);

    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).max(0.0);
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).max(0.0);
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).max(0.0);

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    let cap_l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
    let a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
    let b_out = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;
    [cap_l, a, b_out]
}

/// Convert OKLab `(l, a, b)` back to sRGB `Color` with the given alpha,
/// gently scaling chroma inward if needed to remain inside the sRGB gamut.
pub fn oklab_to_color(l: f32, a: f32, b: f32, alpha: u8) -> Color {
    let l = l.clamp(0.0, 1.0);
    let to_rgb = |ca: f32, cb: f32| -> (f32, f32, f32) {
        let l_ = l + 0.3963377774 * ca + 0.2158037573 * cb;
        let m_ = l - 0.1055613458 * ca - 0.0638541728 * cb;
        let s_ = l - 0.0894841775 * ca - 1.2914855480 * cb;

        let l3 = l_ * l_ * l_;
        let m3 = m_ * m_ * m_;
        let s3 = s_ * s_ * s_;

        let r = 4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3;
        let g = -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3;
        let bl = -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3;
        (r, g, bl)
    };

    let (mut r, mut g, mut bl) = to_rgb(a, b);
    if r < 0.0 || r > 1.0 || g < 0.0 || g > 1.0 || bl < 0.0 || bl > 1.0 {
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        for _ in 0..10 {
            let mid = 0.5 * (lo + hi);
            let (tr, tg, tb) = to_rgb(a * mid, b * mid);
            if tr >= 0.0 && tr <= 1.0 && tg >= 0.0 && tg <= 1.0 && tb >= 0.0 && tb <= 1.0 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let rgb = to_rgb(a * lo, b * lo);
        r = rgb.0;
        g = rgb.1;
        bl = rgb.2;
    }

    Color::rgba(
        linear_to_srgb_u8(r),
        linear_to_srgb_u8(g),
        linear_to_srgb_u8(bl),
        alpha,
    )
}

/// Squared Euclidean distance in OKLab space.
#[inline]
pub fn oklab_distance_sq(a: Color, b: Color) -> f32 {
    let la = color_to_oklab(a);
    let lb = color_to_oklab(b);
    let dl = la[0] - lb[0];
    let da = la[1] - lb[1];
    let db = la[2] - lb[2];
    dl * dl + da * da + db * db
}

/// Euclidean distance in OKLab space.
#[inline]
pub fn oklab_distance(a: Color, b: Color) -> f32 {
    oklab_distance_sq(a, b).sqrt()
}

/// Find the perceptually closest opaque color in `palette` using OKLab distance.
/// Transparent inputs (`a == 0`) remain `Color::TRANSPARENT`.
pub fn nearest_palette_color(c: Color, palette: &[Color]) -> Color {
    if c.a == 0 {
        return Color::TRANSPARENT;
    }
    let mut best: Option<(Color, f32)> = None;
    for &p in palette {
        if p.a == 0 {
            continue;
        }
        let d = oklab_distance_sq(c, p);
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((p, d));
        }
    }
    best.map(|(col, _)| col).unwrap_or(c)
}

/// Parameters for synthesizing a hue-shifted pixel-art color ramp from a base color.
#[derive(Clone, Debug)]
pub struct RampSpec {
    pub base: Color,
    pub steps: usize,
    pub l_min: f32,
    pub l_max: f32,
    /// Cool shift factor (0.0..=1.0) pulling darker stops toward cool blue-violet.
    pub shadow_cool_shift: f32,
    /// Warm shift factor (0.0..=1.0) pulling lighter stops toward warm yellow.
    pub light_warm_shift: f32,
}

impl RampSpec {
    pub fn from_base(base: Color, steps: usize) -> Self {
        Self {
            base,
            steps: steps.clamp(2, 12),
            l_min: 0.22,
            l_max: 0.88,
            shadow_cool_shift: 0.32,
            light_warm_shift: 0.28,
        }
    }
}

/// Shortest signed angular delta from `from` to `to` in `[-PI, PI]`.
fn angle_diff(from: f32, to: f32) -> f32 {
    let mut d = (to - from) % (2.0 * PI);
    if d > PI {
        d -= 2.0 * PI;
    } else if d < -PI {
        d += 2.0 * PI;
    }
    d
}

/// Synthesize a dark-to-light hue-shifted pixel-art ramp from `spec`.
/// Index 0 is darkest shadow, index `steps - 1` is brightest highlight.
pub fn synthesize_ramp(spec: &RampSpec) -> Vec<Color> {
    let steps = spec.steps.clamp(2, 12);
    let [base_l, base_a, base_b] = color_to_oklab(spec.base);
    let base_c = (base_a * base_a + base_b * base_b).sqrt();
    let base_h = base_b.atan2(base_a);

    // Target cool shadow hue (~265 deg in OKLab, deep blue-violet)
    // and warm highlight hue (~95 deg in OKLab, warm sunlit yellow).
    let cool_hue = 265.0_f32.to_radians();
    let warm_hue = 95.0_f32.to_radians();

    let l_min = spec.l_min.clamp(0.08, 0.45);
    let l_max = spec.l_max.clamp(l_min + 0.15, 0.96);

    // Place base lightness near the middle while preserving monotonic distribution.
    let mid_t = ((base_l - l_min) / (l_max - l_min)).clamp(0.25, 0.75);

    let mut ramp = Vec::with_capacity(steps);
    for i in 0..steps {
        let t = i as f32 / (steps - 1) as f32;
        let l = l_min + (l_max - l_min) * t;

        // Distance from mid-tone: negative = shadow side, positive = highlight side.
        let (hue, chroma_scale) = if base_c < 0.012 {
            // Near-neutral gray: introduce subtle cool shadows / warm highlights
            let shift_amt = if t < mid_t {
                ((mid_t - t) / mid_t.max(0.01)) * spec.shadow_cool_shift * 0.035
            } else {
                ((t - mid_t) / (1.0 - mid_t).max(0.01)) * spec.light_warm_shift * 0.025
            };
            let target_h = if t < mid_t { cool_hue } else { warm_hue };
            let c_out = base_c + shift_amt;
            let a = c_out * target_h.cos();
            let b = c_out * target_h.sin();
            ramp.push(oklab_to_color(l, a, b, 255));
            continue;
        } else if t < mid_t {
            let k = ((mid_t - t) / mid_t.max(0.01)).clamp(0.0, 1.0);
            let dh = angle_diff(base_h, cool_hue) * (k * spec.shadow_cool_shift.clamp(0.0, 1.0));
            let c_scale = 1.0 - 0.18 * k * k;
            (base_h + dh, c_scale)
        } else {
            let k = ((t - mid_t) / (1.0 - mid_t).max(0.01)).clamp(0.0, 1.0);
            let dh = angle_diff(base_h, warm_hue) * (k * spec.light_warm_shift.clamp(0.0, 1.0));
            let c_scale = 1.0 - 0.28 * k * k;
            (base_h + dh, c_scale)
        };

        let c_out = (base_c * chroma_scale).max(0.0);
        let a = c_out * hue.cos();
        let b = c_out * hue.sin();
        ramp.push(oklab_to_color(l, a, b, 255));
    }

    ramp
}

/// Extract opaque colors in `rect` and cluster them into dark-to-light ramps by OKLab hue bucket.
pub fn extract_ramps_from_buffer(
    buf: &PixelBuffer,
    rect: Rect2i,
    max_ramps: usize,
) -> Vec<Vec<Color>> {
    let canvas_rect = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    let clamped = rect.intersection(canvas_rect);
    if clamped.is_empty() || max_ramps == 0 {
        return Vec::new();
    }

    let mut seen = HashSet::new();
    let mut colors = Vec::new();
    for y in clamped.y..clamped.bottom() {
        for x in clamped.x..clamped.right() {
            if let Some(c) = buf.get_pixel(x as usize, y as usize) {
                if c.a > 0 && seen.insert(c.to_packed()) {
                    colors.push(c);
                }
            }
        }
    }
    if colors.is_empty() {
        return Vec::new();
    }

    // 7 buckets: 0 = neutral/low chroma, 1..=6 = 60-degree OKLab hue sectors.
    let mut buckets: [Vec<(f32, Color)>; 7] = Default::default();
    for c in colors {
        let [l, a, b] = color_to_oklab(c);
        let chroma = (a * a + b * b).sqrt();
        let idx = if chroma < 0.03 {
            0
        } else {
            let deg = b.atan2(a).to_degrees().rem_euclid(360.0);
            1 + ((deg / 60.0) as usize).min(5)
        };
        buckets[idx].push((l, c));
    }

    let mut ramps: Vec<Vec<Color>> = buckets
        .into_iter()
        .filter(|b| !b.is_empty())
        .map(|mut b| {
            b.sort_by(|x, y| x.0.total_cmp(&y.0));
            b.into_iter().map(|(_, c)| c).collect::<Vec<_>>()
        })
        .collect();

    ramps.sort_by(|a, b| b.len().cmp(&a.len()));
    ramps.truncate(max_ramps);
    ramps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_roundtrip_primary_and_mid_colors() {
        let samples = [
            Color::rgb(0, 0, 0),
            Color::rgb(255, 255, 255),
            Color::rgb(220, 60, 45),
            Color::rgb(58, 157, 93),
            Color::rgb(74, 107, 130),
            Color::rgb(235, 195, 72),
        ];
        for c in samples {
            let [l, a, b] = color_to_oklab(c);
            let out = oklab_to_color(l, a, b, 255);
            assert!((out.r as i32 - c.r as i32).abs() <= 2);
            assert!((out.g as i32 - c.g as i32).abs() <= 2);
            assert!((out.b as i32 - c.b as i32).abs() <= 2);
        }
    }

    #[test]
    fn synthesized_ramp_is_monotonically_lighter() {
        let spec = RampSpec::from_base(Color::rgb(74, 107, 130), 5);
        let ramp = synthesize_ramp(&spec);
        assert_eq!(ramp.len(), 5);
        let ls: Vec<f32> = ramp.iter().map(|&c| color_to_oklab(c)[0]).collect();
        for w in ls.windows(2) {
            assert!(w[1] > w[0] + 0.05, "expected monotonic lightness: {ls:?}");
        }
    }

    #[test]
    fn nearest_palette_color_preserves_transparency_and_snaps() {
        let pal = [Color::rgb(20, 20, 40), Color::rgb(240, 220, 180)];
        assert_eq!(nearest_palette_color(Color::TRANSPARENT, &pal), Color::TRANSPARENT);
        assert_eq!(nearest_palette_color(Color::rgb(30, 32, 55), &pal), pal[0]);
        assert_eq!(nearest_palette_color(Color::rgb(250, 230, 190), &pal), pal[1]);
    }
}
