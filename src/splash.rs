//! Kelv animated 1-bit boot-hold splash screen (0/8 -> 8/8).
//!
//! Renders the canonical 96×96 Kelvin Aperture mark procedurally, blits the
//! pre-rasterized 1-bit `KELV` wordmark and `STARTING` label, and increments
//! only newly filled segments of the 8-segment boot-hold bar across the hold
//! duration so steady-state splash frames require zero per-frame allocations.

use crate::frame::Frame;
use std::time::Duration;

pub const SPLASH_HOLD_MS: u32 = 2700;
pub const SPLASH_HOLD: Duration = Duration::from_millis(SPLASH_HOLD_MS as u64);
pub const SPLASH_SEGMENTS: u32 = 8;

const MARK_SIZE: i32 = 96;
const MARK_CENTER_X: i32 = 160;
const MARK_CENTER_Y: i32 = 80;
const MARK_ARC_INNER: f64 = 9.5 - 3.6 * 0.5;
const MARK_ARC_OUTER: f64 = 9.5 + 3.6 * 0.5;
const MARK_PIVOT_MIN: f64 = 12.0 - 3.4 * 0.5;
const MARK_PIVOT_MAX: f64 = 12.0 + 3.4 * 0.5;
const MARK_NEEDLE: [(f64, f64); 4] = [
    (10.8, 13.2),
    (13.2, 10.8),
    (19.4, 18.0),
    (18.0, 19.4),
];

const BAR_X: i32 = 66;
const BAR_Y: i32 = 208;
const BAR_SEGMENT_W: i32 = 20;
const BAR_SEGMENT_H: i32 = 16;
const BAR_SEGMENT_STEP: i32 = 24;
const BAR_OUTLINE: i32 = 2;

const WORDMARK_X: i32 = 103;
const WORDMARK_Y: i32 = 142;
const WORDMARK_W: i32 = 113;
const WORDMARK_H: i32 = 24;

#[rustfmt::skip]
const WORDMARK_BITS: [u8; 360] = [
    0xF0, 0x0F, 0xC0, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xE0, 0x00, 0x00, 0x07, 0xC0, 0x0F, 0x80,
    0xF0, 0x1F, 0x80, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xE0, 0x00, 0x00, 0x03, 0xC0, 0x0F, 0x00,
    0xF0, 0x3F, 0x00, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xE0, 0x00, 0x00, 0x03, 0xE0, 0x1F, 0x00,
    0xF0, 0x3E, 0x00, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xE0, 0x00, 0x00, 0x03, 0xE0, 0x1F, 0x00,
    0xF0, 0x7E, 0x00, 0x00, 0x7C, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x01, 0xE0, 0x1E, 0x00,
    0xF0, 0xFC, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x01, 0xF0, 0x3E, 0x00,
    0xF0, 0xF8, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x01, 0xF0, 0x3E, 0x00,
    0xF1, 0xF0, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0xF0, 0x3C, 0x00,
    0xF3, 0xF0, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0xF8, 0x7C, 0x00,
    0xF3, 0xE0, 0x00, 0x00, 0x7C, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0xF8, 0x7C, 0x00,
    0xF7, 0xE0, 0x00, 0x00, 0x7F, 0xFE, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x78, 0x78, 0x00,
    0xFF, 0xF0, 0x00, 0x00, 0x7F, 0xFE, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x7C, 0xF8, 0x00,
    0xFF, 0xF0, 0x00, 0x00, 0x7F, 0xFE, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x7C, 0xF8, 0x00,
    0xFF, 0xF8, 0x00, 0x00, 0x7F, 0xFE, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x3C, 0xF0, 0x00,
    0xFF, 0xF8, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x3F, 0xF0, 0x00,
    0xFE, 0xFC, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x3F, 0xF0, 0x00,
    0xFC, 0x7E, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x1F, 0xE0, 0x00,
    0xF8, 0x3E, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x1F, 0xE0, 0x00,
    0xF8, 0x3F, 0x00, 0x00, 0x78, 0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x00, 0x1F, 0xE0, 0x00,
    0xF0, 0x1F, 0x00, 0x00, 0x7C, 0x00, 0x00, 0x01, 0xF0, 0x00, 0x00, 0x00, 0x0F, 0xC0, 0x00,
    0xF0, 0x1F, 0x80, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xFF, 0xFE, 0x00, 0x00, 0x0F, 0xC0, 0x00,
    0xF0, 0x0F, 0x80, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xFF, 0xFE, 0x00, 0x00, 0x0F, 0xC0, 0x00,
    0xF0, 0x0F, 0xC0, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xFF, 0xFE, 0x00, 0x00, 0x07, 0x80, 0x00,
    0xF0, 0x07, 0xE0, 0x00, 0x7F, 0xFF, 0x80, 0x01, 0xFF, 0xFE, 0x00, 0x00, 0x07, 0x80, 0x00,
];

const STARTING_X: i32 = 131;
const STARTING_Y: i32 = 186;
const STARTING_W: i32 = 59;
const STARTING_H: i32 = 11;

#[rustfmt::skip]
const STARTING_BITS: [u8; 88] = [
    0x79, 0xFC, 0x61, 0xF9, 0xFD, 0x98, 0xC7, 0x80,
    0xFD, 0xFC, 0x61, 0xFD, 0xFD, 0x9C, 0xCF, 0xC0,
    0xCC, 0x30, 0xF1, 0x8C, 0x71, 0x9C, 0xCC, 0xE0,
    0xC0, 0x30, 0xF1, 0x8C, 0x71, 0x9C, 0xCC, 0x00,
    0xF0, 0x30, 0xF1, 0xFC, 0x71, 0x9E, 0xCC, 0x00,
    0x7C, 0x30, 0xF9, 0xF8, 0x71, 0x9E, 0xCD, 0xE0,
    0x1E, 0x31, 0x99, 0xB8, 0x71, 0x9B, 0xCD, 0xE0,
    0x06, 0x31, 0xF9, 0x98, 0x71, 0x9B, 0xCC, 0x60,
    0xCE, 0x31, 0xFD, 0x9C, 0x71, 0x99, 0xCC, 0xE0,
    0xFC, 0x33, 0x0D, 0x8C, 0x71, 0x99, 0xCF, 0xC0,
    0x78, 0x33, 0x0D, 0x8E, 0x71, 0x98, 0xC7, 0x80,
];

/// Filled splash segments (0..=8) across `hold_ms`, using 9 equal phases so
/// `8/8` remains visibly completed on the final beat before transitioning.
pub const fn filled_segments(elapsed_ms: u32, hold_ms: u32) -> u32 {
    if hold_ms == 0 {
        return SPLASH_SEGMENTS;
    }
    let step = (elapsed_ms as u64 * (SPLASH_SEGMENTS as u64 + 1)) / hold_ms as u64;
    if step > SPLASH_SEGMENTS as u64 {
        SPLASH_SEGMENTS
    } else {
        step as u32
    }
}

pub struct Splash {
    frame: Frame,
    drawn_segments: u32,
}

impl Splash {
    pub fn new() -> Self {
        let mut frame = Frame::new();
        draw_kelvin_aperture(&mut frame, MARK_CENTER_X, MARK_CENTER_Y, MARK_SIZE);
        frame.blit_1bpp(WORDMARK_X, WORDMARK_Y, WORDMARK_W, WORDMARK_H, &WORDMARK_BITS, true);
        frame.blit_1bpp(STARTING_X, STARTING_Y, STARTING_W, STARTING_H, &STARTING_BITS, true);
        for index in 0..SPLASH_SEGMENTS as i32 {
            draw_empty_segment(&mut frame, index);
        }
        Self {
            frame,
            drawn_segments: 0,
        }
    }

    pub fn step(segments: u32) -> Frame {
        let mut splash = Self::new();
        splash.set_segments(segments);
        splash.frame
    }

    pub fn frame_for_elapsed(&mut self, elapsed: Duration) -> &[u8] {
        let elapsed_ms = elapsed.as_millis().min(u32::MAX as u128) as u32;
        self.set_segments(filled_segments(elapsed_ms, SPLASH_HOLD_MS));
        self.frame.bytes()
    }

    pub fn set_segments(&mut self, segments: u32) {
        let target = segments.min(SPLASH_SEGMENTS);
        if target == self.drawn_segments {
            return;
        }
        if target > self.drawn_segments {
            for index in self.drawn_segments..target {
                let x = BAR_X + index as i32 * BAR_SEGMENT_STEP;
                self.frame
                    .fill_rect(x, BAR_Y, BAR_SEGMENT_W, BAR_SEGMENT_H, true);
            }
        } else {
            for index in target..self.drawn_segments {
                draw_empty_segment(&mut self.frame, index as i32);
            }
        }
        self.drawn_segments = target;
    }
}

fn draw_empty_segment(frame: &mut Frame, index: i32) {
    let x = BAR_X + index * BAR_SEGMENT_STEP;
    frame.fill_rect(x, BAR_Y, BAR_SEGMENT_W, BAR_SEGMENT_H, false);
    frame.stroke_rect(x, BAR_Y, BAR_SEGMENT_W, BAR_SEGMENT_H, BAR_OUTLINE, true);
}

fn draw_kelvin_aperture(frame: &mut Frame, cx: i32, cy: i32, size: i32) {
    let x0 = cx - size / 2;
    let y0 = cy - size / 2;
    let scale = 24.0 / size as f64;
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let gx = (px as f64 + (sx as f64 + 0.5) * 0.25) * scale;
                    let gy = (py as f64 + (sy as f64 + 0.5) * 0.25) * scale;
                    if hit_canonical_mark(gx, gy) {
                        hits += 1;
                    }
                }
            }
            if hits >= 8 {
                frame.pixel(x0 + px, y0 + py, true);
            }
        }
    }
}

fn hit_canonical_mark(x24: f64, y24: f64) -> bool {
    let dx = x24 - 12.0;
    let dy = y24 - 12.0;
    let r = (dx * dx + dy * dy).sqrt();
    let in_open = dx > 0.0 && dy > 0.0;
    if !in_open && (MARK_ARC_INNER..=MARK_ARC_OUTER).contains(&r) {
        return true;
    }
    if (MARK_PIVOT_MIN..=MARK_PIVOT_MAX).contains(&x24)
        && (MARK_PIVOT_MIN..=MARK_PIVOT_MAX).contains(&y24)
    {
        return true;
    }
    point_in_polygon(x24, y24, &MARK_NEEDLE)
}

fn point_in_polygon(px: f64, py: f64, vertices: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut j = vertices.len() - 1;
    for (i, &(xi, yi)) in vertices.iter().enumerate() {
        let (xj, yj) = vertices[j];
        if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN_SPLASH_5_RGB565: &[u8] = include_bytes!("../kelv-design/frames/00-splash.rgb565");

    #[test]
    fn splash_steps_are_strict_1bit() {
        for segments in 0..=SPLASH_SEGMENTS {
            let frame = Splash::step(segments);
            assert!(frame.is_strict_1bit(), "step {segments} must stay strict 1-bit");
        }
    }

    #[test]
    fn splash_step_5_matches_kelv_design_golden_frame() {
        let frame = Splash::step(5);
        assert_eq!(frame.bytes(), GOLDEN_SPLASH_5_RGB565);
    }

    #[test]
    fn splash_hold_progression_covers_all_nine_phases() {
        assert_eq!(filled_segments(0, SPLASH_HOLD_MS), 0);
        assert_eq!(filled_segments(299, SPLASH_HOLD_MS), 0);
        assert_eq!(filled_segments(300, SPLASH_HOLD_MS), 1);
        assert_eq!(filled_segments(1500, SPLASH_HOLD_MS), 5);
        assert_eq!(filled_segments(2400, SPLASH_HOLD_MS), 8);
        assert_eq!(filled_segments(2700, SPLASH_HOLD_MS), 8);
        assert_eq!(filled_segments(0, 0), SPLASH_SEGMENTS);
    }

    #[test]
    fn incremental_and_reset_updates_match_fresh_frames() {
        let mut splash = Splash::new();
        assert_eq!(splash.frame_for_elapsed(Duration::ZERO), Splash::step(0).bytes());
        for step in 1..=SPLASH_SEGMENTS {
            let elapsed = Duration::from_millis((step * 300) as u64);
            assert_eq!(splash.frame_for_elapsed(elapsed), Splash::step(step).bytes());
        }
        splash.set_segments(3);
        assert_eq!(splash.frame.bytes(), Splash::step(3).bytes());
    }
}
