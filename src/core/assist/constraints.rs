//! Pixel-level editing constraints: alpha lock, palette lock, and silhouette/forbidden clip masks.

use crate::core::assist::color_ramp::nearest_palette_color;
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;

/// Precomputed boolean clip mask over a target rectangle.
#[derive(Clone, Debug)]
pub struct ClipMask {
    pub rect: Rect2i,
    allowed: Vec<bool>,
}

const MAX_CLIP_MASK_PIXELS: usize = 67_108_864;

impl ClipMask {
    /// Build a clip mask from an optional reference silhouette (dilated by `max_expand_px`
    /// in Chebyshev distance) minus an optional forbidden layer mask.
    pub fn build(
        rect: Rect2i,
        reference: Option<&PixelBuffer>,
        max_expand_px: i32,
        forbid: Option<&PixelBuffer>,
    ) -> Self {
        let w = rect.w.max(0) as usize;
        let h = rect.h.max(0) as usize;
        let Some(total) = w.checked_mul(h).filter(|&n| n <= MAX_CLIP_MASK_PIXELS) else {
            return Self {
                rect: Rect2i::new(rect.x, rect.y, 0, 0),
                allowed: Vec::new(),
            };
        };
        let mut allowed = vec![true; total];
        if total == 0 {
            return Self { rect, allowed };
        }

        if let Some(ref_buf) = reference {
            let expand = max_expand_px.clamp(0, 256);
            let mut base = vec![false; total];
            for ly in 0..h {
                let cy = rect.y + ly as i32;
                for lx in 0..w {
                    let cx = rect.x + lx as i32;
                    if cx >= 0
                        && cy >= 0
                        && ref_buf
                            .get_pixel(cx as usize, cy as usize)
                            .is_some_and(|c| c.a > 0)
                    {
                        base[ly * w + lx] = true;
                    }
                }
            }
            if expand == 0 {
                allowed = base;
            } else {
                allowed.fill(false);
                for ly in 0..h {
                    for lx in 0..w {
                        if !base[ly * w + lx] {
                            continue;
                        }
                        let y0 = (ly as i32 - expand).max(0) as usize;
                        let y1 = (ly as i32 + expand).min(h as i32 - 1) as usize;
                        let x0 = (lx as i32 - expand).max(0) as usize;
                        let x1 = (lx as i32 + expand).min(w as i32 - 1) as usize;
                        for dy in y0..=y1 {
                            for dx in x0..=x1 {
                                allowed[dy * w + dx] = true;
                            }
                        }
                    }
                }
            }
        }

        if let Some(forbid_buf) = forbid {
            for ly in 0..h {
                let cy = rect.y + ly as i32;
                for lx in 0..w {
                    let cx = rect.x + lx as i32;
                    if cx >= 0
                        && cy >= 0
                        && forbid_buf
                            .get_pixel(cx as usize, cy as usize)
                            .is_some_and(|c| c.a > 0)
                    {
                        allowed[ly * w + lx] = false;
                    }
                }
            }
        }

        Self { rect, allowed }
    }

    #[inline]
    pub fn allows(&self, x: i32, y: i32) -> bool {
        if !self.rect.contains(x, y) {
            return false;
        }
        let lx = (x - self.rect.x) as usize;
        let ly = (y - self.rect.y) as usize;
        let w = self.rect.w as usize;
        self.allowed.get(ly * w + lx).copied().unwrap_or(false)
    }
}

/// Editing constraints enforced atomically on every pixel write.
#[derive(Clone, Debug, Default)]
pub struct EditConstraints {
    /// When true, only existing opaque (`a > 0`) pixels in the target buffer may be modified.
    pub alpha_lock: bool,
    /// When set, any non-transparent color written is snapped to the nearest OKLab palette entry.
    pub palette_lock: Option<Vec<Color>>,
    /// When set, writes outside allowed coordinates are ignored.
    pub clip_mask: Option<ClipMask>,
}

impl EditConstraints {
    pub fn none() -> Self {
        Self::default()
    }

    /// Write a single pixel respecting bounds, `alpha_lock`, `clip_mask`, and `palette_lock`.
    /// Returns `true` if a pixel was written.
    pub fn apply_pixel(
        &self,
        buf: &mut PixelBuffer,
        x: i32,
        y: i32,
        color: Color,
        rect: Rect2i,
    ) -> bool {
        if x < 0 || y < 0 || !rect.contains(x, y) {
            return false;
        }
        let (ux, uy) = (x as usize, y as usize);
        if ux >= buf.width() || uy >= buf.height() {
            return false;
        }
        if self.alpha_lock && buf.get_pixel(ux, uy).is_none_or(|c| c.a == 0) {
            return false;
        }
        if let Some(mask) = &self.clip_mask {
            if !mask.allows(x, y) {
                return false;
            }
        }
        let final_color = match &self.palette_lock {
            Some(pal) if color.a > 0 && !pal.is_empty() => nearest_palette_color(color, pal),
            _ => color,
        };
        buf.set_pixel(ux, uy, final_color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_lock_blocks_transparent_writes() {
        let mut buf = PixelBuffer::new(8, 8);
        buf.set_pixel(2, 2, Color::rgb(10, 20, 30));
        let rect = Rect2i::new(0, 0, 8, 8);
        let c = EditConstraints {
            alpha_lock: true,
            ..Default::default()
        };
        assert!(!c.apply_pixel(&mut buf, 1, 1, Color::WHITE, rect));
        assert!(c.apply_pixel(&mut buf, 2, 2, Color::WHITE, rect));
        assert_eq!(buf.get_pixel(1, 1), Some(Color::TRANSPARENT));
        assert_eq!(buf.get_pixel(2, 2), Some(Color::WHITE));
    }

    #[test]
    fn clip_mask_expands_reference_and_respects_forbid() {
        let mut ref_buf = PixelBuffer::new(10, 10);
        ref_buf.set_pixel(5, 5, Color::WHITE);
        let mut forbid = PixelBuffer::new(10, 10);
        forbid.set_pixel(6, 5, Color::BLACK);
        let rect = Rect2i::new(0, 0, 10, 10);
        let mask = ClipMask::build(rect, Some(&ref_buf), 1, Some(&forbid));
        assert!(mask.allows(5, 5));
        assert!(mask.allows(4, 4));
        assert!(!mask.allows(6, 5));
        assert!(!mask.allows(7, 5));
    }

    #[test]
    fn clip_mask_guards_extreme_expand_and_oversized_rect() {
        let mut ref_buf = PixelBuffer::new(8, 8);
        ref_buf.set_pixel(4, 4, Color::WHITE);
        // Negative expand (e.g. u32::MAX cast to i32 == -1) clamps to 0.
        let mask_neg = ClipMask::build(
            Rect2i::new(0, 0, 8, 8),
            Some(&ref_buf),
            u32::MAX as i32,
            None,
        );
        assert!(mask_neg.allows(4, 4));
        assert!(!mask_neg.allows(0, 0));

        let mask_max = ClipMask::build(Rect2i::new(0, 0, 8, 8), Some(&ref_buf), i32::MAX, None);
        assert!(mask_max.allows(0, 0));
        assert!(mask_max.allows(7, 7));

        let huge = ClipMask::build(Rect2i::new(0, 0, 100_000, 100_000), None, 0, None);
        assert!(!huge.allows(0, 0));
    }
}
