//! Agent-friendly pixel-art workflow primitives: palette symbol maps,
//! ASCII grid formatting/parsing, project assist metadata, silhouette
//! profiling, overlay/region comparison, multi-frame consistency auditing,
//! and pre-delivery ready checks.
//!
//! Pure core module: no UI crates, no filesystem I/O, deterministic and
//! headless-testable.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::core::assist::constraints::ClipMask;
use crate::core::assist::lint::{lint_region, LintOptions, LintReport};
use crate::core::assist::perception::{audit_layer_fit, LayerFitReport};
use crate::core::buffer::PixelBuffer;
use crate::core::color::Color;
use crate::core::math::Rect2i;

/// Convenience alias for [`LayerFitReport`] used in ready-check reports.
pub type LayerFitAudit = LayerFitReport;

/// Default symbol assignment order for opaque palette colors.
/// Excludes digits `0-9`, `.` (transparent), and `?` (unmapped).
pub const PALETTE_SYMBOL_ALPHABET: &str = "obwcdefghijklmnpqrstuvxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Maximum sample coordinates stored for unmapped or differing pixels.
const MAX_SAMPLE_COORDS: usize = 64;

/// Maximum number of frames/regions audited in a single consistency report.
pub const MAX_CONSISTENCY_FRAMES: usize = 512;

/// Bidirectional mapping between single-character ASCII symbols and straight-alpha
/// RGBA8 colors, with optional human-readable labels.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteSymbolMap {
    #[serde(default)]
    pub symbols: BTreeMap<char, [u8; 4]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<char, String>,
}

impl PaletteSymbolMap {
    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty() && self.labels.is_empty()
    }

    /// Returns `true` if `ch` is an ASCII graphic character that is not a digit,
    /// `.`, `?`, or whitespace.
    pub fn is_valid_symbol(ch: char) -> bool {
        ch.is_ascii_graphic() && !ch.is_ascii_digit() && ch != '.' && ch != '?'
    }

    /// Assigns `ch` to `color` with an optional descriptive `label`.
    pub fn set_symbol(
        &mut self,
        ch: char,
        color: [u8; 4],
        label: Option<String>,
    ) -> Result<(), String> {
        if !Self::is_valid_symbol(ch) {
            return Err(format!(
                "invalid palette symbol '{ch}': must be ASCII graphic and not a digit, '.', or '?'"
            ));
        }
        self.symbols.insert(ch, color);
        match label {
            Some(text) if !text.is_empty() => {
                self.labels.insert(ch, text);
            }
            _ => {
                self.labels.remove(&ch);
            }
        }
        Ok(())
    }

    /// Removes `ch` from the symbol map and label table. Returns `true` if the
    /// symbol existed.
    pub fn remove_symbol(&mut self, ch: char) -> bool {
        self.labels.remove(&ch);
        self.symbols.remove(&ch).is_some()
    }

    /// Looks up the deterministic symbol mapped to `rgba`, if any.
    pub fn symbol_for_color(&self, rgba: [u8; 4]) -> Option<char> {
        self.symbols
            .iter()
            .find_map(|(&ch, &c)| (c == rgba).then_some(ch))
    }

    /// Looks up the RGBA color mapped to `ch`, if any.
    pub fn color_for_symbol(&self, ch: char) -> Option<[u8; 4]> {
        self.symbols.get(&ch).copied()
    }

    /// Assigns unmapped opaque colors found inside `rect` in descending
    /// frequency order using the next unused characters from
    /// [`PALETTE_SYMBOL_ALPHABET`].
    pub fn ensure_from_buffer(&mut self, buf: &PixelBuffer, rect: Rect2i) {
        let bounds = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
        let r = rect.intersection(bounds);
        if r.is_empty() {
            return;
        }

        let mut counts: BTreeMap<[u8; 4], usize> = BTreeMap::new();
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let c = buf.get_pixel_unchecked(x as usize, y as usize);
                if c.a > 0 {
                    *counts.entry([c.r, c.g, c.b, c.a]).or_insert(0) += 1;
                }
            }
        }

        let mut ordered: Vec<([u8; 4], usize)> = counts.into_iter().collect();
        ordered.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        for (rgba, _) in ordered {
            if self.symbol_for_color(rgba).is_some() {
                continue;
            }
            let Some(next_ch) = self.next_free_symbol() else {
                break;
            };
            self.symbols.insert(next_ch, rgba);
        }
    }

    /// Assigns unmapped opaque palette entries in slice order using the next
    /// unused characters from [`PALETTE_SYMBOL_ALPHABET`].
    pub fn ensure_from_palette(&mut self, palette: &[[u8; 4]]) {
        for &rgba in palette {
            if rgba[3] == 0 || self.symbol_for_color(rgba).is_some() {
                continue;
            }
            let Some(next_ch) = self.next_free_symbol() else {
                break;
            };
            self.symbols.insert(next_ch, rgba);
        }
    }

    fn next_free_symbol(&self) -> Option<char> {
        PALETTE_SYMBOL_ALPHABET
            .chars()
            .find(|ch| !self.symbols.contains_key(ch))
    }
}

/// Rendering mode for [`format_ascii_grid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AsciiGridMode {
    Color,
    Mask,
}

/// Formatted ASCII grid output with legend and unmapped-color diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsciiGridOutput {
    pub grid: String,
    pub rows: Vec<String>,
    pub legend: BTreeMap<char, ([u8; 4], usize, Option<String>)>,
    pub unmapped_count: usize,
    pub unmapped_coords: Vec<[i32; 2]>,
}

/// Formats `rect` of `buf` as an ASCII grid using `symbol_map`.
pub fn format_ascii_grid(
    buf: &PixelBuffer,
    rect: Rect2i,
    symbol_map: &PaletteSymbolMap,
    spaced: bool,
    rulers: bool,
    mode: AsciiGridMode,
) -> AsciiGridOutput {
    let bounds = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    let r = rect.intersection(bounds);
    if r.is_empty() {
        return AsciiGridOutput {
            grid: String::new(),
            rows: Vec::new(),
            legend: BTreeMap::new(),
            unmapped_count: 0,
            unmapped_coords: Vec::new(),
        };
    }

    let w = r.w as usize;
    let h = r.h as usize;
    let mut rows = Vec::with_capacity(h);
    let mut legend: BTreeMap<char, ([u8; 4], usize, Option<String>)> = BTreeMap::new();
    let mut unmapped_count = 0usize;
    let mut unmapped_coords = Vec::new();

    for local_y in 0..h {
        let y = r.y + local_y as i32;
        let mut tokens = Vec::with_capacity(w);
        for local_x in 0..w {
            let x = r.x + local_x as i32;
            let c = buf.get_pixel_unchecked(x as usize, y as usize);
            let ch = if c.a == 0 {
                '.'
            } else {
                match mode {
                    AsciiGridMode::Mask => '#',
                    AsciiGridMode::Color => {
                        let rgba = [c.r, c.g, c.b, c.a];
                        if let Some(sym) = symbol_map.symbol_for_color(rgba) {
                            let entry = legend.entry(sym).or_insert_with(|| {
                                (rgba, 0, symbol_map.labels.get(&sym).cloned())
                            });
                            entry.1 += 1;
                            sym
                        } else {
                            unmapped_count += 1;
                            if unmapped_coords.len() < MAX_SAMPLE_COORDS {
                                unmapped_coords.push([x, y]);
                            }
                            '?'
                        }
                    }
                }
            };
            tokens.push(ch);
        }
        rows.push(format_token_row(&tokens, spaced));
    }

    let grid = assemble_grid(&rows, w, spaced, rulers);
    AsciiGridOutput {
        grid,
        rows,
        legend,
        unmapped_count,
        unmapped_coords,
    }
}

/// Parses an ASCII pixel grid (spaced or compact, with optional column/row
/// rulers) into a 2D `Vec<Vec<Option<Color>>>`.
pub fn parse_ascii_grid(
    text: &str,
    expected_w: Option<usize>,
    expected_h: Option<usize>,
    lookup: &BTreeMap<char, Option<Color>>,
) -> Result<Vec<Vec<Option<Color>>>, String> {
    let raw_lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();

    if raw_lines.is_empty() {
        if expected_h == Some(0) {
            return Ok(Vec::new());
        }
        return Err("ASCII grid is empty".to_string());
    }

    let mut start_idx = 0usize;
    if is_top_ruler_line(raw_lines[0], raw_lines.len(), expected_w, lookup) {
        start_idx = 1;
    }

    let data_lines = &raw_lines[start_idx..];
    if data_lines.is_empty() {
        if expected_h == Some(0) {
            return Ok(Vec::new());
        }
        return Err("ASCII grid contains only a ruler header and no pixel rows".to_string());
    }

    let mut char_rows: Vec<Vec<char>> = Vec::with_capacity(data_lines.len());
    for (row_idx, line) in data_lines.iter().enumerate() {
        let mut tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        if should_strip_row_number(&tokens, expected_w, lookup) {
            tokens.remove(0);
        }

        let row_chars: Vec<char> = if tokens.len() == 1 {
            tokens[0].chars().collect()
        } else {
            let mut chars = Vec::with_capacity(tokens.len());
            for (tok_idx, tok) in tokens.iter().enumerate() {
                let mut iter = tok.chars();
                let Some(ch) = iter.next() else {
                    continue;
                };
                if iter.next().is_some() {
                    return Err(format!(
                        "row {row_idx}, token {tok_idx}: expected single-character symbol in spaced row, got \"{tok}\""
                    ));
                }
                chars.push(ch);
            }
            chars
        };

        if row_chars.is_empty() {
            return Err(format!("row {row_idx} has no symbols"));
        }
        char_rows.push(row_chars);
    }

    if char_rows.is_empty() {
        if expected_h == Some(0) {
            return Ok(Vec::new());
        }
        return Err("ASCII grid contains no pixel rows".to_string());
    }

    let width = char_rows[0].len();
    for (row_idx, row) in char_rows.iter().enumerate() {
        if row.len() != width {
            return Err(format!(
                "inconsistent row width at row {row_idx}: expected {width}, got {}",
                row.len()
            ));
        }
    }

    if let Some(ew) = expected_w {
        if width != ew {
            return Err(format!(
                "grid width mismatch: expected {ew}, got {width}"
            ));
        }
    }
    if let Some(eh) = expected_h {
        if char_rows.len() != eh {
            return Err(format!(
                "grid height mismatch: expected {eh}, got {}",
                char_rows.len()
            ));
        }
    }

    let mut out = Vec::with_capacity(char_rows.len());
    for (row_idx, row) in char_rows.iter().enumerate() {
        let mut parsed_row = Vec::with_capacity(width);
        for (col_idx, &ch) in row.iter().enumerate() {
            if let Some(mapped) = lookup.get(&ch) {
                parsed_row.push(*mapped);
            } else if ch == '.' {
                parsed_row.push(None);
            } else {
                return Err(format!(
                    "unknown symbol '{ch}' at row {row_idx}, col {col_idx}"
                ));
            }
        }
        out.push(parsed_row);
    }

    Ok(out)
}

fn is_top_ruler_line(
    line: &str,
    total_lines: usize,
    expected_w: Option<usize>,
    lookup: &BTreeMap<char, Option<Color>>,
) -> bool {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.is_empty() {
        return false;
    }

    // Spaced column ruler: every token is a single ASCII digit `0..9`.
    let all_single_digits = tokens
        .iter()
        .all(|t| t.len() == 1 && t.chars().next().is_some_and(|c| c.is_ascii_digit()));
    if all_single_digits {
        let all_in_lookup = tokens
            .iter()
            .all(|t| t.chars().next().is_some_and(|c| lookup.contains_key(&c)));
        if !all_in_lookup {
            if total_lines >= 2 {
                return true;
            }
            if expected_w.is_some_and(|w| tokens.len() == w) {
                return true;
            }
        }
    }

    // Compact column ruler: a single all-digit token of length >= expected_w (or >= 2 when unspecified).
    if tokens.len() == 1 && tokens[0].chars().all(|c| c.is_ascii_digit()) {
        let all_in_lookup = tokens[0].chars().all(|c| lookup.contains_key(&c));
        let min_len = expected_w.unwrap_or(2);
        if !all_in_lookup && tokens[0].len() >= min_len && total_lines >= 2 {
            return true;
        }
    }

    false
}

fn should_strip_row_number(
    tokens: &[&str],
    expected_w: Option<usize>,
    lookup: &BTreeMap<char, Option<Color>>,
) -> bool {
    if tokens.len() < 2 {
        return false;
    }
    let first = tokens[0];
    if first.is_empty() || !first.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }

    // If `first` is a single digit explicitly present in `lookup`, only strip
    // it if stripping makes the row width match `expected_w`.
    if first.len() == 1 {
        let ch = first.chars().next().unwrap();
        if lookup.contains_key(&ch) {
            if let Some(ew) = expected_w {
                let remaining_w = if tokens.len() == 2 {
                    tokens[1].chars().count()
                } else {
                    tokens.len() - 1
                };
                return remaining_w == ew && tokens.len() != ew;
            }
            return false;
        }
    }

    // When `expected_w` is provided, verify stripping matches (or at least does
    // not break) expected width; when unspecified, any non-lookup leading
    // integer followed by pixel tokens is a row ruler prefix.
    if let Some(ew) = expected_w {
        let remaining_w = if tokens.len() == 2 {
            tokens[1].chars().count()
        } else {
            tokens.len() - 1
        };
        return remaining_w == ew;
    }
    true
}

/// Named anchor or anatomical landmark inside a region.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Landmark {
    pub name: String,
    pub x: i32,
    pub y: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Project-level art direction notes and per-object design specs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleGuide {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline_px: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline_rules: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dithering: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub object_specs: BTreeMap<String, String>,
}

impl StyleGuide {
    pub fn is_empty(&self) -> bool {
        self.light_dir.is_none()
            && self.outline_px.is_none()
            && self.outline_rules.is_none()
            && self.dithering.is_none()
            && self.notes.is_none()
            && self.object_specs.is_empty()
    }
}

/// Tracked workflow completion state for a tile-grid region.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionProgress {
    pub status: String,
    #[serde(default)]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocking_issues: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Project-persistent assist workflow metadata embedded in [`crate::core::document::Document`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistMetadata {
    #[serde(default, skip_serializing_if = "PaletteSymbolMap::is_empty")]
    pub palette_symbols: PaletteSymbolMap,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub landmarks: BTreeMap<String, Vec<Landmark>>,
    #[serde(default, skip_serializing_if = "StyleGuide::is_empty")]
    pub style_guide: StyleGuide,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub progress: BTreeMap<String, RegionProgress>,
}

impl AssistMetadata {
    /// Canonical string key for a tile-grid region `(col, row)`.
    pub fn region_key(col: i32, row: i32) -> String {
        region_key(col, row)
    }

    pub fn is_empty(&self) -> bool {
        self.palette_symbols.is_empty()
            && self.landmarks.is_empty()
            && self.style_guide.is_empty()
            && self.progress.is_empty()
    }
}

/// Canonical string key for a tile-grid region `(col, row)`.
pub fn region_key(col: i32, row: i32) -> String {
    format!("{col},{row}")
}

/// Horizontal silhouette measurements for a single non-empty scanline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SilhouetteRow {
    pub y: i32,
    pub local_y: i32,
    pub x_min: i32,
    pub x_max: i32,
    pub width: i32,
    pub opaque_count: usize,
    pub spans: Vec<[i32; 2]>,
}

/// Scanline-by-scanline silhouette width profile of a region.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SilhouetteProfile {
    pub rect: [i32; 4],
    pub min_y: Option<i32>,
    pub max_y: Option<i32>,
    pub max_width: i32,
    pub total_opaque: usize,
    pub rows: Vec<SilhouetteRow>,
}

/// Computes the per-row silhouette span profile of opaque (`a > 0`) pixels inside `rect`.
pub fn compute_silhouette_profile(buf: &PixelBuffer, rect: Rect2i) -> SilhouetteProfile {
    let bounds = Rect2i::new(0, 0, buf.width() as i32, buf.height() as i32);
    let r = rect.intersection(bounds);
    if r.is_empty() {
        return SilhouetteProfile {
            rect: [r.x, r.y, r.w, r.h],
            min_y: None,
            max_y: None,
            max_width: 0,
            total_opaque: 0,
            rows: Vec::new(),
        };
    }

    let mut min_y: Option<i32> = None;
    let mut max_y: Option<i32> = None;
    let mut max_width = 0i32;
    let mut total_opaque = 0usize;
    let mut rows = Vec::new();

    for local_y in 0..r.h {
        let y = r.y + local_y;
        let mut spans: Vec<[i32; 2]> = Vec::new();
        let mut opaque_count = 0usize;
        let mut in_span = false;
        let mut span_start = 0i32;

        for x in r.x..r.right() {
            let opaque = buf.get_pixel_unchecked(x as usize, y as usize).a > 0;
            if opaque {
                opaque_count += 1;
                if !in_span {
                    in_span = true;
                    span_start = x;
                }
            } else if in_span {
                spans.push([span_start, x - 1]);
                in_span = false;
            }
        }
        if in_span {
            spans.push([span_start, r.right() - 1]);
        }

        if opaque_count > 0 {
            let x_min = spans[0][0];
            let x_max = spans.last().unwrap()[1];
            let width = x_max - x_min + 1;
            if min_y.is_none() {
                min_y = Some(y);
            }
            max_y = Some(y);
            max_width = max_width.max(width);
            total_opaque += opaque_count;
            rows.push(SilhouetteRow {
                y,
                local_y,
                x_min,
                x_max,
                width,
                opaque_count,
                spans,
            });
        }
    }

    SilhouetteProfile {
        rect: [r.x, r.y, r.w, r.h],
        min_y,
        max_y,
        max_width,
        total_opaque,
        rows,
    }
}

/// Visual and quantitative silhouette overlay between two equal-sized regions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverlayReport {
    pub grid: String,
    pub rows: Vec<String>,
    pub width: i32,
    pub height: i32,
    pub only_a: usize,
    pub only_b: usize,
    pub both: usize,
    pub neither: usize,
    pub iou: f32,
}

/// Computes an ASCII silhouette overlay (`'.'` neither, `'A'` only A, `'B'` only B,
/// `'*'` both) and silhouette IoU between two equal-sized regions.
pub fn compute_overlay_grid(
    buf_a: &PixelBuffer,
    rect_a: Rect2i,
    buf_b: &PixelBuffer,
    rect_b: Rect2i,
    spaced: bool,
    rulers: bool,
) -> Result<OverlayReport, String> {
    if rect_a.w <= 0 || rect_a.h <= 0 || rect_b.w <= 0 || rect_b.h <= 0 {
        return Err("overlay rects must have positive width and height".to_string());
    }
    if rect_a.w != rect_b.w || rect_a.h != rect_b.h {
        return Err(format!(
            "overlay rect size mismatch: rect_a is {}x{}, rect_b is {}x{}",
            rect_a.w, rect_a.h, rect_b.w, rect_b.h
        ));
    }

    let w = rect_a.w as usize;
    let h = rect_a.h as usize;
    let mut rows = Vec::with_capacity(h);
    let mut only_a = 0usize;
    let mut only_b = 0usize;
    let mut both = 0usize;
    let mut neither = 0usize;

    for ly in 0..h {
        let mut tokens = Vec::with_capacity(w);
        for lx in 0..w {
            let oa = sample_or_transparent(buf_a, rect_a.x + lx as i32, rect_a.y + ly as i32).a > 0;
            let ob = sample_or_transparent(buf_b, rect_b.x + lx as i32, rect_b.y + ly as i32).a > 0;
            let ch = match (oa, ob) {
                (true, true) => {
                    both += 1;
                    '*'
                }
                (true, false) => {
                    only_a += 1;
                    'A'
                }
                (false, true) => {
                    only_b += 1;
                    'B'
                }
                (false, false) => {
                    neither += 1;
                    '.'
                }
            };
            tokens.push(ch);
        }
        rows.push(format_token_row(&tokens, spaced));
    }

    let union = only_a + only_b + both;
    let iou = if union == 0 {
        1.0
    } else {
        both as f32 / union as f32
    };
    let grid = assemble_grid(&rows, w, spaced, rulers);

    Ok(OverlayReport {
        grid,
        rows,
        width: rect_a.w,
        height: rect_a.h,
        only_a,
        only_b,
        both,
        neither,
        iou,
    })
}

/// Pixel-by-pixel comparison summary between two equal-sized regions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompareReport {
    pub width: i32,
    pub height: i32,
    pub total_pixels: usize,
    pub exact_matches: usize,
    pub differing_pixels: usize,
    pub alpha_diffs: usize,
    pub color_diffs: usize,
    pub exact_match_ratio: f32,
    pub silhouette_iou: f32,
    pub sample_diffs: Vec<[i32; 2]>,
}

/// Compares `rect_a` of `buf_a` against `rect_b` of `buf_b`.
pub fn compare_regions(
    buf_a: &PixelBuffer,
    rect_a: Rect2i,
    buf_b: &PixelBuffer,
    rect_b: Rect2i,
) -> Result<CompareReport, String> {
    if rect_a.w <= 0 || rect_a.h <= 0 || rect_b.w <= 0 || rect_b.h <= 0 {
        return Err("compare rects must have positive width and height".to_string());
    }
    if rect_a.w != rect_b.w || rect_a.h != rect_b.h {
        return Err(format!(
            "compare rect size mismatch: rect_a is {}x{}, rect_b is {}x{}",
            rect_a.w, rect_a.h, rect_b.w, rect_b.h
        ));
    }

    let w = rect_a.w as usize;
    let h = rect_a.h as usize;
    let total_pixels = w * h;
    let mut exact_matches = 0usize;
    let mut differing_pixels = 0usize;
    let mut alpha_diffs = 0usize;
    let mut color_diffs = 0usize;
    let mut both_opaque = 0usize;
    let mut union_opaque = 0usize;
    let mut sample_diffs = Vec::new();

    for ly in 0..h {
        for lx in 0..w {
            let ca = sample_or_transparent(buf_a, rect_a.x + lx as i32, rect_a.y + ly as i32);
            let cb = sample_or_transparent(buf_b, rect_b.x + lx as i32, rect_b.y + ly as i32);
            let oa = ca.a > 0;
            let ob = cb.a > 0;
            if oa || ob {
                union_opaque += 1;
                if oa && ob {
                    both_opaque += 1;
                }
            }

            let is_match = (!oa && !ob) || ca == cb;
            if is_match {
                exact_matches += 1;
            } else {
                differing_pixels += 1;
                if ca.a != cb.a {
                    alpha_diffs += 1;
                } else {
                    color_diffs += 1;
                }
                if sample_diffs.len() < MAX_SAMPLE_COORDS {
                    sample_diffs.push([lx as i32, ly as i32]);
                }
            }
        }
    }

    let exact_match_ratio = if total_pixels == 0 {
        1.0
    } else {
        exact_matches as f32 / total_pixels as f32
    };
    let silhouette_iou = if union_opaque == 0 {
        1.0
    } else {
        both_opaque as f32 / union_opaque as f32
    };

    Ok(CompareReport {
        width: rect_a.w,
        height: rect_a.h,
        total_pixels,
        exact_matches,
        differing_pixels,
        alpha_diffs,
        color_diffs,
        exact_match_ratio,
        silhouette_iou,
        sample_diffs,
    })
}

/// Per-frame geometric and palette metrics used in [`ConsistencyReport`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameMetrics {
    pub label: String,
    pub opaque_pixels: usize,
    pub bbox: Option<[i32; 4]>,
    pub centroid: Option<[f32; 2]>,
    pub unique_colors: usize,
    pub colors: Vec<[u8; 4]>,
}

/// Horizontal mirror-symmetry check between two frames (e.g. Left vs Right).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MirrorPairCheck {
    pub left_index: usize,
    pub right_index: usize,
    pub left_label: String,
    pub right_label: String,
    pub exact_mirror_ratio: f32,
    pub silhouette_mirror_ratio: f32,
    pub mismatched_pixels: usize,
    pub silhouette_mismatches: usize,
    pub passed_exact: bool,
    pub passed_silhouette: bool,
}

/// Cross-frame / cross-direction consistency audit report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConsistencyReport {
    pub frames: Vec<FrameMetrics>,
    pub bbox_width_range: Option<[i32; 2]>,
    pub bbox_height_range: Option<[i32; 2]>,
    pub area_range: Option<[usize; 2]>,
    pub max_centroid_shift: f32,
    pub shared_colors: Vec<[u8; 4]>,
    pub inconsistent_colors: Vec<([u8; 4], Vec<usize>)>,
    pub mirror_checks: Vec<MirrorPairCheck>,
    pub warnings: Vec<String>,
    pub passed: bool,
}

/// Audits bounding-box stability, area stability, centroid drift, palette
/// consistency, and optional horizontal mirror pairs across `frames`.
pub fn compute_consistency_report(
    frames: &[(&str, &PixelBuffer, Rect2i)],
    mirror_pairs: &[(usize, usize)],
    max_bbox_jump_px: i32,
    max_area_ratio_diff: f32,
    mirror_exact_required: bool,
) -> Result<ConsistencyReport, String> {
    if frames.len() > MAX_CONSISTENCY_FRAMES {
        return Err(format!(
            "consistency report frame count {} exceeds maximum {MAX_CONSISTENCY_FRAMES}",
            frames.len()
        ));
    }
    let mut metrics = Vec::with_capacity(frames.len());
    let mut color_presence: BTreeMap<[u8; 4], Vec<usize>> = BTreeMap::new();
    let mut non_empty_count = 0usize;

    let mut min_w = i32::MAX;
    let mut max_w = i32::MIN;
    let mut min_h = i32::MAX;
    let mut max_h = i32::MIN;
    let mut min_area = usize::MAX;
    let mut max_area = 0usize;

    for (idx, &(label, buf, rect)) in frames.iter().enumerate() {
        let mut opaque_pixels = 0usize;
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_y = i32::MAX;
        let mut max_y = i32::MIN;
        let mut sum_x = 0.0f64;
        let mut sum_y = 0.0f64;
        let mut color_set: BTreeSet<[u8; 4]> = BTreeSet::new();

        if rect.w > 0 && rect.h > 0 {
            for ly in 0..rect.h {
                for lx in 0..rect.w {
                    let c = sample_or_transparent(buf, rect.x + lx, rect.y + ly);
                    if c.a > 0 {
                        opaque_pixels += 1;
                        min_x = min_x.min(lx);
                        max_x = max_x.max(lx);
                        min_y = min_y.min(ly);
                        max_y = max_y.max(ly);
                        sum_x += lx as f64;
                        sum_y += ly as f64;
                        color_set.insert([c.r, c.g, c.b, c.a]);
                    }
                }
            }
        }

        let colors: Vec<[u8; 4]> = color_set.into_iter().collect();
        for &rgba in &colors {
            color_presence.entry(rgba).or_default().push(idx);
        }

        let (bbox, centroid) = if opaque_pixels > 0 {
            non_empty_count += 1;
            let bw = max_x - min_x + 1;
            let bh = max_y - min_y + 1;
            min_w = min_w.min(bw);
            max_w = max_w.max(bw);
            min_h = min_h.min(bh);
            max_h = max_h.max(bh);
            min_area = min_area.min(opaque_pixels);
            max_area = max_area.max(opaque_pixels);
            (
                Some([min_x, min_y, bw, bh]),
                Some([
                    (sum_x / opaque_pixels as f64) as f32,
                    (sum_y / opaque_pixels as f64) as f32,
                ]),
            )
        } else {
            (None, None)
        };

        metrics.push(FrameMetrics {
            label: label.to_string(),
            opaque_pixels,
            bbox,
            centroid,
            unique_colors: colors.len(),
            colors,
        });
    }

    let (bbox_width_range, bbox_height_range, area_range) = if non_empty_count > 0 {
        (
            Some([min_w, max_w]),
            Some([min_h, max_h]),
            Some([min_area, max_area]),
        )
    } else {
        (None, None, None)
    };

    let mut max_centroid_shift = 0.0f32;
    let centroids: Vec<[f32; 2]> = metrics.iter().filter_map(|m| m.centroid).collect();
    for i in 0..centroids.len() {
        for j in (i + 1)..centroids.len() {
            let dx = centroids[i][0] - centroids[j][0];
            let dy = centroids[i][1] - centroids[j][1];
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > max_centroid_shift {
                max_centroid_shift = dist;
            }
        }
    }

    let mut shared_colors = Vec::new();
    let mut inconsistent_colors = Vec::new();
    if non_empty_count > 0 {
        for (rgba, indices) in color_presence {
            if indices.len() == non_empty_count {
                shared_colors.push(rgba);
            } else {
                inconsistent_colors.push((rgba, indices));
            }
        }
    }

    let mut warnings = Vec::new();
    let mut passed = true;

    if let Some([lo, hi]) = bbox_width_range {
        if hi - lo > max_bbox_jump_px {
            warnings.push(format!(
                "bounding-box width varies by {}px ({lo}..{hi}), exceeding max_bbox_jump_px={max_bbox_jump_px}",
                hi - lo
            ));
            passed = false;
        }
    }
    if let Some([lo, hi]) = bbox_height_range {
        if hi - lo > max_bbox_jump_px {
            warnings.push(format!(
                "bounding-box height varies by {}px ({lo}..{hi}), exceeding max_bbox_jump_px={max_bbox_jump_px}",
                hi - lo
            ));
            passed = false;
        }
    }
    if let Some([lo, hi]) = area_range {
        if hi > 0 {
            let diff_ratio = (hi - lo) as f32 / hi as f32;
            if diff_ratio > max_area_ratio_diff {
                warnings.push(format!(
                    "opaque area ratio difference {:.3} ({lo}..{hi}) exceeds max_area_ratio_diff={max_area_ratio_diff:.3}",
                    diff_ratio
                ));
                passed = false;
            }
        }
    }

    let mut mirror_checks = Vec::with_capacity(mirror_pairs.len());
    for &(li, ri) in mirror_pairs {
        if li >= frames.len() || ri >= frames.len() {
            warnings.push(format!(
                "mirror pair ({li}, {ri}) out of range for {} frames",
                frames.len()
            ));
            passed = false;
            continue;
        }

        let (left_label, left_buf, left_rect) = frames[li];
        let (right_label, right_buf, right_rect) = frames[ri];

        if left_rect.w != right_rect.w
            || left_rect.h != right_rect.h
            || left_rect.w <= 0
            || left_rect.h <= 0
        {
            warnings.push(format!(
                "mirror pair ({left_label}, {right_label}) has incompatible rect dimensions ({}x{} vs {}x{})",
                left_rect.w, left_rect.h, right_rect.w, right_rect.h
            ));
            let fallback_pixels =
                (left_rect.w.max(0) as usize).saturating_mul(left_rect.h.max(0) as usize);
            mirror_checks.push(MirrorPairCheck {
                left_index: li,
                right_index: ri,
                left_label: left_label.to_string(),
                right_label: right_label.to_string(),
                exact_mirror_ratio: 0.0,
                silhouette_mirror_ratio: 0.0,
                mismatched_pixels: fallback_pixels,
                silhouette_mismatches: fallback_pixels,
                passed_exact: false,
                passed_silhouette: false,
            });
            passed = false;
            continue;
        }

        let w = left_rect.w;
        let h = left_rect.h;
        let total = (w as usize) * (h as usize);
        let mut mismatched_pixels = 0usize;
        let mut silhouette_mismatches = 0usize;
        let mut both_opaque = 0usize;
        let mut union_opaque = 0usize;

        for ly in 0..h {
            for lx in 0..w {
                let mx = w - 1 - lx;
                let cl = sample_or_transparent(left_buf, left_rect.x + lx, left_rect.y + ly);
                let cr = sample_or_transparent(right_buf, right_rect.x + mx, right_rect.y + ly);
                let ol = cl.a > 0;
                let or = cr.a > 0;
                if ol || or {
                    union_opaque += 1;
                    if ol && or {
                        both_opaque += 1;
                    } else {
                        silhouette_mismatches += 1;
                    }
                }
                let exact = (!ol && !or) || cl == cr;
                if !exact {
                    mismatched_pixels += 1;
                }
            }
        }

        let exact_mirror_ratio = if total == 0 {
            1.0
        } else {
            (total - mismatched_pixels) as f32 / total as f32
        };
        let silhouette_mirror_ratio = if union_opaque == 0 {
            1.0
        } else {
            both_opaque as f32 / union_opaque as f32
        };
        let passed_exact = mismatched_pixels == 0;
        let passed_silhouette = silhouette_mismatches == 0;

        if mirror_exact_required && !passed_exact {
            warnings.push(format!(
                "mirror pair ({left_label}, {right_label}) failed exact mirror check ({mismatched_pixels} mismatched pixels)"
            ));
            passed = false;
        } else if !mirror_exact_required && !passed_silhouette {
            warnings.push(format!(
                "mirror pair ({left_label}, {right_label}) failed silhouette mirror check ({silhouette_mismatches} mismatched silhouette pixels)"
            ));
            passed = false;
        }

        mirror_checks.push(MirrorPairCheck {
            left_index: li,
            right_index: ri,
            left_label: left_label.to_string(),
            right_label: right_label.to_string(),
            exact_mirror_ratio,
            silhouette_mirror_ratio,
            mismatched_pixels,
            silhouette_mismatches,
            passed_exact,
            passed_silhouette,
        });
    }

    Ok(ConsistencyReport {
        frames: metrics,
        bbox_width_range,
        bbox_height_range,
        area_range,
        max_centroid_shift,
        shared_colors,
        inconsistent_colors,
        mirror_checks,
        warnings,
        passed,
    })
}

/// Threshold configuration for [`evaluate_ready_check`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReadyCheckConfig {
    pub max_orphans: usize,
    pub max_pinholes: usize,
    pub max_doubles: usize,
    pub max_jaggies: usize,
    pub max_overhang_px: usize,
    pub max_forbidden_overlap_px: usize,
    pub allow_palette_leaks: bool,
    pub require_non_empty: bool,
    pub low_contrast_threshold: f32,
}

impl Default for ReadyCheckConfig {
    fn default() -> Self {
        Self {
            max_orphans: 0,
            max_pinholes: 0,
            max_doubles: 0,
            max_jaggies: 4,
            max_overhang_px: 0,
            max_forbidden_overlap_px: 0,
            allow_palette_leaks: false,
            require_non_empty: true,
            low_contrast_threshold: 0.06,
        }
    }
}

/// Combined quality gate report returned by [`evaluate_ready_check`].
#[derive(Clone, Debug, Serialize)]
pub struct ReadyCheckReport {
    pub ready: bool,
    pub blocking_issues: Vec<String>,
    pub warnings: Vec<String>,
    pub lint: LintReport,
    pub layer_fit: Option<LayerFitAudit>,
    pub opaque_pixels: usize,
}

/// Runs pixel-art lint and optional layer-fit checks against `config` to
/// determine whether a region is ready for delivery.
pub fn evaluate_ready_check(
    buf: &PixelBuffer,
    rect: Rect2i,
    reference: Option<&PixelBuffer>,
    forbid: Option<&PixelBuffer>,
    max_expand_px: i32,
    allowed_palette: Option<&[Color]>,
    config: &ReadyCheckConfig,
) -> ReadyCheckReport {
    let lint_opts = LintOptions {
        allowed_palette: allowed_palette.map(|p| p.to_vec()),
        low_contrast_threshold: config.low_contrast_threshold,
    };
    let lint = lint_region(buf, rect, &lint_opts);
    let opaque_pixels = lint.opaque_pixels;

    let layer_fit = reference.map(|ref_buf| audit_layer_fit(buf, ref_buf, rect, forbid));

    let mut blocking_issues = Vec::new();
    let mut warnings = Vec::new();

    if config.require_non_empty && opaque_pixels == 0 {
        blocking_issues.push("region is empty (0 opaque pixels)".to_string());
    }
    if lint.exterior_orphans.len() > config.max_orphans {
        blocking_issues.push(format!(
            "{} exterior orphan pixels exceed max_orphans={}",
            lint.exterior_orphans.len(),
            config.max_orphans
        ));
    }
    if lint.pinholes.len() > config.max_pinholes {
        blocking_issues.push(format!(
            "{} pinhole pixels exceed max_pinholes={}",
            lint.pinholes.len(),
            config.max_pinholes
        ));
    }
    if lint.doubles.len() > config.max_doubles {
        blocking_issues.push(format!(
            "{} outline double pixels exceed max_doubles={}",
            lint.doubles.len(),
            config.max_doubles
        ));
    }
    if lint.jaggies.len() > config.max_jaggies {
        blocking_issues.push(format!(
            "{} silhouette jaggies exceed max_jaggies={}",
            lint.jaggies.len(),
            config.max_jaggies
        ));
    }
    if !config.allow_palette_leaks && !lint.palette_leaks.is_empty() {
        blocking_issues.push(format!(
            "{} pixels use colors outside the allowed palette",
            lint.palette_leaks.len()
        ));
    }

    if let (Some(ref_buf), Some(ref fit)) = (reference, &layer_fit) {
        let expand = max_expand_px.max(0);
        let mask = ClipMask::build(rect, Some(ref_buf), expand, None);
        let mut overhang_violations = 0usize;
        if rect.w > 0 && rect.h > 0 {
            for ly in 0..rect.h {
                for lx in 0..rect.w {
                    let x = rect.x + lx;
                    let y = rect.y + ly;
                    if sample_or_transparent(buf, x, y).a > 0 && !mask.allows(x, y) {
                        overhang_violations += 1;
                    }
                }
            }
        }
        if overhang_violations > config.max_overhang_px {
            if expand == 0 {
                blocking_issues.push(format!(
                    "{overhang_violations} overhanging pixels exceed max_overhang_px={}",
                    config.max_overhang_px
                ));
            } else {
                blocking_issues.push(format!(
                    "{overhang_violations} overhanging pixels outside max_expand_px={expand} exceed max_overhang_px={}",
                    config.max_overhang_px
                ));
            }
        }

        if fit.forbidden_overlap_pixels > config.max_forbidden_overlap_px {
            blocking_issues.push(format!(
                "{} forbidden-overlap pixels exceed max_forbidden_overlap_px={}",
                fit.forbidden_overlap_pixels, config.max_forbidden_overlap_px
            ));
        }
        if fit.gap_pixels > 0 {
            warnings.push(format!(
                "{} gap pixels between subject and reference layer",
                fit.gap_pixels
            ));
        }
    } else if let Some(forbid_buf) = forbid {
        let mut forbidden_count = 0usize;
        if rect.w > 0 && rect.h > 0 {
            for ly in 0..rect.h {
                for lx in 0..rect.w {
                    let x = rect.x + lx;
                    let y = rect.y + ly;
                    if sample_or_transparent(buf, x, y).a > 0
                        && sample_or_transparent(forbid_buf, x, y).a > 0
                    {
                        forbidden_count += 1;
                    }
                }
            }
        }
        if forbidden_count > config.max_forbidden_overlap_px {
            blocking_issues.push(format!(
                "{forbidden_count} forbidden-overlap pixels exceed max_forbidden_overlap_px={}",
                config.max_forbidden_overlap_px
            ));
        }
    }

    if lint.pillow_shading_warning {
        warnings.push(format!(
            "pillow shading warning (score={:.2})",
            lint.pillow_shading_score
        ));
    }
    if lint.banding_runs > 0 {
        warnings.push(format!("{} color banding runs detected", lint.banding_runs));
    }
    if !lint.low_contrast_pairs.is_empty() {
        warnings.push(format!(
            "{} low-contrast color pairs below threshold {:.3}",
            lint.low_contrast_pairs.len(),
            config.low_contrast_threshold
        ));
    }
    if !lint.isolated_detail_pixels.is_empty() {
        warnings.push(format!(
            "{} isolated interior detail pixels",
            lint.isolated_detail_pixels.len()
        ));
    }
    let clipped = lint.border_clipping.top
        + lint.border_clipping.bottom
        + lint.border_clipping.left
        + lint.border_clipping.right;
    if clipped > 0 {
        warnings.push(format!(
            "border clipping: top={} bottom={} left={} right={}",
            lint.border_clipping.top,
            lint.border_clipping.bottom,
            lint.border_clipping.left,
            lint.border_clipping.right
        ));
    }

    let ready = blocking_issues.is_empty();
    ReadyCheckReport {
        ready,
        blocking_issues,
        warnings,
        lint,
        layer_fit,
        opaque_pixels,
    }
}

pub(crate) fn format_token_row(tokens: &[char], spaced: bool) -> String {
    if spaced {
        let mut s = String::with_capacity(tokens.len().saturating_mul(2));
        for (i, &ch) in tokens.iter().enumerate() {
            if i > 0 {
                s.push(' ');
            }
            s.push(ch);
        }
        s
    } else {
        tokens.iter().collect()
    }
}

pub(crate) fn assemble_grid(rows: &[String], width: usize, spaced: bool, rulers: bool) -> String {
    if !rulers {
        return rows.join("\n");
    }
    let mut lines = Vec::with_capacity(rows.len() + 1);
    let col_header = if spaced {
        (0..width)
            .map(|x| (x % 10).to_string())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        (0..width)
            .map(|x| char::from_digit((x % 10) as u32, 10).unwrap())
            .collect::<String>()
    };
    lines.push(format!("    {col_header}"));
    for (y, row) in rows.iter().enumerate() {
        lines.push(format!("{y:3} {row}"));
    }
    lines.join("\n")
}

fn sample_or_transparent(buf: &PixelBuffer, x: i32, y: i32) -> Color {
    if x < 0 || y < 0 || x as usize >= buf.width() || y as usize >= buf.height() {
        Color::TRANSPARENT
    } else {
        buf.get_pixel_unchecked(x as usize, y as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf_from_rows(w: usize, h: usize, pixels: &[(usize, usize, Color)]) -> PixelBuffer {
        let mut buf = PixelBuffer::new(w, h);
        for &(x, y, c) in pixels {
            buf.set_pixel(x, y, c);
        }
        buf
    }

    #[test]
    fn palette_symbol_map_validation_and_assignment() {
        let mut map = PaletteSymbolMap::default();
        assert!(map.is_empty());
        assert!(!PaletteSymbolMap::is_valid_symbol('0'));
        assert!(!PaletteSymbolMap::is_valid_symbol('9'));
        assert!(!PaletteSymbolMap::is_valid_symbol('.'));
        assert!(!PaletteSymbolMap::is_valid_symbol('?'));
        assert!(!PaletteSymbolMap::is_valid_symbol(' '));
        assert!(PaletteSymbolMap::is_valid_symbol('o'));
        assert!(PaletteSymbolMap::is_valid_symbol('#'));

        assert!(map.set_symbol('5', [1, 2, 3, 255], None).is_err());
        map.set_symbol('o', [10, 10, 10, 255], Some("outline".into()))
            .unwrap();
        assert_eq!(map.symbol_for_color([10, 10, 10, 255]), Some('o'));
        assert_eq!(map.color_for_symbol('o'), Some([10, 10, 10, 255]));
        assert!(!map.is_empty());

        let red = Color::rgb(200, 0, 0);
        let blue = Color::rgb(0, 0, 200);
        let buf = buf_from_rows(
            4,
            2,
            &[
                (0, 0, red),
                (1, 0, red),
                (2, 0, red),
                (0, 1, blue),
                (1, 1, Color::rgb(10, 10, 10)),
            ],
        );
        map.ensure_from_buffer(&buf, Rect2i::new(0, 0, 4, 2));
        // 'o' is already taken; 'b' goes to most frequent unmapped (red), 'w' to blue.
        assert_eq!(map.symbol_for_color([200, 0, 0, 255]), Some('b'));
        assert_eq!(map.symbol_for_color([0, 0, 200, 255]), Some('w'));

        map.ensure_from_palette(&[[0, 0, 0, 0], [0, 200, 0, 255]]);
        assert_eq!(map.symbol_for_color([0, 200, 0, 255]), Some('c'));

        assert!(map.remove_symbol('o'));
        assert!(!map.remove_symbol('o'));
        assert!(map.labels.get(&'o').is_none());
    }

    #[test]
    fn ascii_grid_format_and_parse_roundtrip_spaced_and_compact() {
        let mut map = PaletteSymbolMap::default();
        let outline = Color::rgb(20, 20, 20);
        let fill = Color::rgb(100, 180, 90);
        let unmapped = Color::rgb(255, 0, 255);
        map.set_symbol('o', [20, 20, 20, 255], Some("outline".into()))
            .unwrap();
        map.set_symbol('f', [100, 180, 90, 255], None).unwrap();

        let buf = buf_from_rows(
            4,
            3,
            &[
                (1, 0, outline),
                (2, 0, outline),
                (1, 1, fill),
                (2, 1, unmapped),
                (0, 2, outline),
            ],
        );

        let spaced_ruled = format_ascii_grid(
            &buf,
            Rect2i::new(0, 0, 4, 3),
            &map,
            true,
            true,
            AsciiGridMode::Color,
        );
        assert_eq!(spaced_ruled.unmapped_count, 1);
        assert_eq!(spaced_ruled.unmapped_coords, vec![[2, 1]]);
        assert_eq!(spaced_ruled.rows, vec![". o o .", ". f ? .", "o . . ."]);
        assert!(spaced_ruled.grid.starts_with("    0 1 2 3\n  0 . o o ."));

        let mask = format_ascii_grid(
            &buf,
            Rect2i::new(0, 0, 4, 3),
            &map,
            false,
            false,
            AsciiGridMode::Mask,
        );
        assert_eq!(mask.grid, ".##.\n.##.\n#...");

        // Parse back with rulers (both spaced and compact) using clean lookup.
        let mut lookup = BTreeMap::new();
        lookup.insert('o', Some(outline));
        lookup.insert('f', Some(fill));

        let spaced_clean = "    0 1 2 3\n  0 . o o .\n  1 . f f .\n  2 o . . .";
        let parsed = parse_ascii_grid(spaced_clean, Some(4), Some(3), &lookup).unwrap();
        assert_eq!(parsed[0], vec![None, Some(outline), Some(outline), None]);
        assert_eq!(parsed[1], vec![None, Some(fill), Some(fill), None]);
        assert_eq!(parsed[2], vec![Some(outline), None, None, None]);

        let compact_ruled = "    0123\n  0 .oo.\n  1 .ff.\n  2 o...";
        let parsed_compact = parse_ascii_grid(compact_ruled, Some(4), Some(3), &lookup).unwrap();
        assert_eq!(parsed_compact, parsed);

        // Reject unknown symbol and mismatched dimensions.
        assert!(parse_ascii_grid(". o x .", Some(4), Some(1), &lookup).is_err());
        assert!(parse_ascii_grid(". o\n. o o", None, None, &lookup).is_err());
        assert!(parse_ascii_grid(". o\n. o", Some(3), Some(2), &lookup).is_err());
    }

    #[test]
    fn silhouette_profile_overlay_and_compare() {
        let red = Color::rgb(220, 40, 40);
        let blue = Color::rgb(40, 40, 220);
        let a = buf_from_rows(4, 4, &[(0, 1, red), (1, 1, red), (3, 1, red), (1, 2, red)]);
        let b = buf_from_rows(4, 4, &[(1, 1, blue), (2, 1, blue), (1, 2, red)]);

        let prof = compute_silhouette_profile(&a, Rect2i::new(0, 0, 4, 4));
        assert_eq!(prof.min_y, Some(1));
        assert_eq!(prof.max_y, Some(2));
        assert_eq!(prof.max_width, 4);
        assert_eq!(prof.total_opaque, 4);
        assert_eq!(prof.rows[0].spans, vec![[0, 1], [3, 3]]);

        let ov = compute_overlay_grid(
            &a,
            Rect2i::new(0, 0, 4, 4),
            &b,
            Rect2i::new(0, 0, 4, 4),
            false,
            false,
        )
        .unwrap();
        assert_eq!(ov.both, 2);
        assert_eq!(ov.only_a, 2);
        assert_eq!(ov.only_b, 1);
        assert_eq!(ov.rows[1], "A*BA");
        assert!((ov.iou - (2.0 / 5.0)).abs() < 1e-5);

        let cmp = compare_regions(&a, Rect2i::new(0, 0, 4, 4), &b, Rect2i::new(0, 0, 4, 4)).unwrap();
        assert_eq!(cmp.total_pixels, 16);
        assert_eq!(cmp.alpha_diffs, 3);
        assert_eq!(cmp.color_diffs, 1);
        assert_eq!(cmp.differing_pixels, 4);
        assert_eq!(cmp.exact_matches, 12);
    }

    #[test]
    fn consistency_report_detects_mirror_and_inconsistent_colors() {
        let c1 = Color::rgb(30, 30, 30);
        let c2 = Color::rgb(200, 180, 50);
        let left = buf_from_rows(4, 4, &[(0, 1, c1), (1, 1, c2), (1, 2, c1)]);
        let right_mirrored = buf_from_rows(4, 4, &[(3, 1, c1), (2, 1, c2), (2, 2, c1)]);

        let rect = Rect2i::new(0, 0, 4, 4);
        let rep = compute_consistency_report(
            &[("left", &left, rect), ("right", &right_mirrored, rect)],
            &[(0, 1)],
            1,
            0.1,
            true,
        )
        .expect("consistency report should succeed");
        assert!(rep.passed);
        assert_eq!(rep.mirror_checks.len(), 1);
        assert!(rep.mirror_checks[0].passed_exact);
        assert_eq!(rep.shared_colors.len(), 2);
        assert!(rep.inconsistent_colors.is_empty());
    }

    #[test]
    fn ready_check_flags_empty_and_passes_clean_block() {
        let empty = PixelBuffer::new(8, 8);
        let r = Rect2i::new(0, 0, 8, 8);
        let cfg = ReadyCheckConfig::default();
        let rep_empty = evaluate_ready_check(&empty, r, None, None, 0, None, &cfg);
        assert!(!rep_empty.ready);
        assert!(!rep_empty.blocking_issues.is_empty());

        let solid = Color::rgb(40, 120, 200);
        let mut clean = PixelBuffer::new(8, 8);
        for y in 2..6 {
            for x in 2..6 {
                clean.set_pixel(x, y, solid);
            }
        }
        let rep_clean = evaluate_ready_check(&clean, r, Some(&clean), None, 0, Some(&[solid]), &cfg);
        assert!(rep_clean.ready, "issues: {:?}", rep_clean.blocking_issues);
        assert_eq!(rep_clean.opaque_pixels, 16);
    }

    #[test]
    fn ready_check_overhang_uses_chebyshev_clip_mask() {
        let solid = Color::rgb(40, 120, 200);
        let r = Rect2i::new(0, 0, 12, 12);
        let cfg = ReadyCheckConfig::default();

        // Reference silhouette: 4x4 block at (3..7, 3..7).
        let mut ref_buf = PixelBuffer::new(12, 12);
        for y in 3..7 {
            for x in 3..7 {
                ref_buf.set_pixel(x, y, solid);
            }
        }

        // Subject dilated by 1px in Chebyshev distance (includes diagonal corners at
        // Manhattan distance 2, e.g. (2, 2), (7, 2), (2, 7), (7, 7)).
        let mut diag_1px = PixelBuffer::new(12, 12);
        for y in 2..8 {
            for x in 2..8 {
                diag_1px.set_pixel(x, y, solid);
            }
        }
        let rep_1px =
            evaluate_ready_check(&diag_1px, r, Some(&ref_buf), None, 1, Some(&[solid]), &cfg);
        assert!(
            rep_1px.ready,
            "1px diagonal expansion must pass max_expand_px=1, issues: {:?}",
            rep_1px.blocking_issues
        );
        assert!(rep_1px.layer_fit.is_some());

        // Same subject with max_expand_px=0 must be rejected.
        let rep_0px =
            evaluate_ready_check(&diag_1px, r, Some(&ref_buf), None, 0, Some(&[solid]), &cfg);
        assert!(!rep_0px.ready);
        assert!(rep_0px.blocking_issues.iter().any(|s| s.contains("overhang")));

        // Subject expanded to 2px outside reference must be rejected by max_expand_px=1.
        let mut expand_2px = PixelBuffer::new(12, 12);
        for y in 1..9 {
            for x in 1..9 {
                expand_2px.set_pixel(x, y, solid);
            }
        }
        let rep_2px_fail =
            evaluate_ready_check(&expand_2px, r, Some(&ref_buf), None, 1, Some(&[solid]), &cfg);
        assert!(!rep_2px_fail.ready);
        assert!(
            rep_2px_fail
                .blocking_issues
                .iter()
                .any(|s| s.contains("overhang")),
            "expected overhang blocking issue, got: {:?}",
            rep_2px_fail.blocking_issues
        );
        // And passes when max_expand_px=2.
        let rep_2px_ok =
            evaluate_ready_check(&expand_2px, r, Some(&ref_buf), None, 2, Some(&[solid]), &cfg);
        assert!(rep_2px_ok.ready, "issues: {:?}", rep_2px_ok.blocking_issues);
    }

    #[test]
    fn consistency_report_rejects_excessive_frame_count() {
        let buf = PixelBuffer::new(4, 4);
        let rect = Rect2i::new(0, 0, 4, 4);
        let frames: Vec<(&str, &PixelBuffer, Rect2i)> =
            vec![("f", &buf, rect); MAX_CONSISTENCY_FRAMES + 1];
        let err = compute_consistency_report(&frames, &[], 4, 0.5, false)
            .expect_err("expected frame cap error");
        assert!(err.contains("exceeds maximum"));
    }
}
