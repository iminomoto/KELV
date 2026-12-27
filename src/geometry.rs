//! 1-bit geometry helpers for the dashboard.
//!
//! Shapes are rasterized directly at panel resolution. Rounded rectangles use
//! a signed-distance field with 4×4 supersampling so the thresholded output
//! matches the C# GDI+ anti-aliased paths, without any GDI+ drawing per frame.

use crate::frame::Frame;
use crate::protocol::{HEIGHT, WIDTH};

const SAMPLES: i32 = 4;
const SAMPLE_HITS: i32 = SAMPLES * SAMPLES / 2;

#[derive(Clone, Copy, Debug)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
}

/// Signed distance to a rounded rectangle; negative inside.
pub fn sdf_rounded_rect(px: f32, py: f32, rect: RectF, radius: f32) -> f32 {
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let hx = rect.w * 0.5;
    let hy = rect.h * 0.5;
    let r = radius.min(hx).min(hy);
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// A 1-bit mask over a panel-aligned bounding box.
pub struct Mask {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    bits: Vec<u64>,
}

impl Mask {
    fn empty(x: i32, y: i32, w: i32, h: i32) -> Self {
        let words = (w as usize * h as usize).div_ceil(64);
        Self {
            x,
            y,
            w,
            h,
            bits: vec![0; words],
        }
    }

    fn set_local(&mut self, lx: i32, ly: i32) {
        let index = (ly * self.w + lx) as usize;
        self.bits[index / 64] |= 1u64 << (index % 64);
    }

    pub fn get(&self, x: i32, y: i32) -> bool {
        let lx = x - self.x;
        let ly = y - self.y;
        if lx < 0 || ly < 0 || lx >= self.w || ly >= self.h {
            return false;
        }
        let index = (ly * self.w + lx) as usize;
        (self.bits[index / 64] >> (index % 64)) & 1 != 0
    }

    pub fn blit(&self, frame: &mut Frame, white: bool) {
        for ly in 0..self.h {
            for lx in 0..self.w {
                if self.get(self.x + lx, self.y + ly) {
                    frame.pixel(self.x + lx, self.y + ly, white);
                }
            }
        }
    }
}

fn mask_from(rect: RectF, pad: f32, predicate: impl Fn(f32, f32) -> bool) -> Mask {
    let x0 = (rect.x - pad).floor() as i32;
    let y0 = (rect.y - pad).floor() as i32;
    let x1 = (rect.right() + pad).ceil() as i32;
    let y1 = (rect.bottom() + pad).ceil() as i32;
    let mut mask = Mask::empty(x0, y0, x1 - x0, y1 - y0);
    let inv = 1.0 / SAMPLES as f32;
    for ly in 0..mask.h {
        for lx in 0..mask.w {
            let px = (x0 + lx) as f32;
            let py = (y0 + ly) as f32;
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let fx = px + (sx as f32 + 0.5) * inv;
                    let fy = py + (sy as f32 + 0.5) * inv;
                    if predicate(fx, fy) {
                        hits += 1;
                    }
                }
            }
            if hits >= SAMPLE_HITS {
                mask.set_local(lx, ly);
            }
        }
    }
    mask
}

/// Filled rounded rectangle (the card body).
pub fn mask_fill(rect: RectF, radius: f32) -> Mask {
    mask_from(rect, 1.0, |x, y| sdf_rounded_rect(x, y, rect, radius) <= 0.0)
}

/// Stroke of `width` pixels centered on the rounded rectangle path.
///
/// The C# renderer uses `PenAlignment.Inset`, which GDI+ treats as centered:
/// a 1 px pen straddles the path boundary, giving each adjacent pixel row 50%
/// coverage. Both pass the 128 threshold, so borders threshold to 2 px.
pub fn mask_stroke(rect: RectF, radius: f32, width: f32) -> Mask {
    let half = width * 0.5;
    mask_from(rect, half + 1.0, |x, y| {
        sdf_rounded_rect(x, y, rect, radius).abs() <= half
    })
}

/// Distance from a point to a segment.
pub fn distance_to_segment(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = x0 + t * dx;
    let cy = y0 + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// Thresholded thick line segment (half-width in pixels, flat ends).
pub fn thick_line(
    frame: &mut Frame,
    a: (f32, f32),
    b: (f32, f32),
    half_width: f32,
    clip: Option<&Mask>,
    white: bool,
) {
    let (x0, y0) = a;
    let (x1, y1) = b;
    let min_x = ((x0.min(x1) - half_width - 1.0).floor() as i32).max(0);
    let max_x = ((x0.max(x1) + half_width + 1.0).ceil() as i32).min(WIDTH as i32 - 1);
    let min_y = ((y0.min(y1) - half_width - 1.0).floor() as i32).max(0);
    let max_y = ((y0.max(y1) + half_width + 1.0).ceil() as i32).min(HEIGHT as i32 - 1);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            if let Some(mask) = clip {
                if !mask.get(x, y) {
                    continue;
                }
            }
            let d = distance_to_segment(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1);
            if d <= half_width {
                frame.pixel(x, y, white);
            }
        }
    }
}

/// Even-odd polygon fill sampled at pixel centers (GDI+ aliased fill parity).
pub fn fill_polygon(
    frame: &mut Frame,
    points: &[(f32, f32)],
    clip: Option<&Mask>,
    white: bool,
) {
    if points.len() < 3 {
        return;
    }
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(_, y) in points {
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let min_y = (min_y.floor() as i32).max(0);
    let max_y = (max_y.ceil() as i32).min(HEIGHT as i32 - 1);
    let mut crossings: Vec<f32> = Vec::with_capacity(16);
    for y in min_y..=max_y {
        let scan = y as f32 + 0.5;
        crossings.clear();
        for i in 0..points.len() {
            let (x1, y1) = points[i];
            let (x2, y2) = points[(i + 1) % points.len()];
            if (y1 <= scan && y2 > scan) || (y2 <= scan && y1 > scan) {
                let t = (scan - y1) / (y2 - y1);
                crossings.push(x1 + (x2 - x1) * t);
            }
        }
        crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut i = 0;
        while i + 1 < crossings.len() {
            let x0 = crossings[i];
            let x1 = crossings[i + 1];
            let start = ((x0 - 0.5).ceil() as i32).max(0);
            let end = (((x1 - 0.5).ceil() as i32) - 1).min(WIDTH as i32 - 1);
            for x in start..=end {
                if clip.is_none_or(|mask| mask.get(x, y)) {
                    frame.pixel(x, y, white);
                }
            }
            i += 2;
        }
    }
}

pub fn rotate(x: f32, y: f32, cx: f32, cy: f32, cos: f32, sin: f32) -> (f32, f32) {
    let dx = x - cx;
    let dy = y - cy;
    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
}
