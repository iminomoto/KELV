//! Kelv animated 1-bit boot-hold splash screen (0/8 -> 8/8).
//!
//! Renders the canonical 96×96 Kelvin Aperture mark procedurally, blits the
//! pre-rasterized 1-bit `KELV` wordmark, and repaints only the interior
//! columns of the continuous progress bar that changed across the hold
//! duration so steady-state splash frames require zero per-frame allocations.
//!
//! Layout on the 320×240 panel (no status text): the mark is centered at
//! (160, 77) with its visible ink on rows 32..=121, the wordmark sits at
//! y = 142..=165, and the progress bar at y = 192..=207. That leaves equal
//! 32 px top and bottom margins, a 20 px mark-to-wordmark gap, and a 26 px
//! wordmark-to-bar gap; mark, wordmark, and bar are all horizontally centered.

use crate::frame::Frame;
use std::time::Duration;

pub const SPLASH_HOLD_MS: u32 = 2700;
pub const SPLASH_HOLD: Duration = Duration::from_millis(SPLASH_HOLD_MS as u64);
/// Preview steps (`0..=8`) used by the frame sheets and `--dump-splash`.
pub const SPLASH_PROGRESS_STEPS: u32 = 8;

const MARK_SIZE: i32 = 96;
const MARK_CENTER_X: i32 = 160;
const MARK_CENTER_Y: i32 = 77;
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
const BAR_Y: i32 = 192;
const BAR_W: i32 = 188;
const BAR_H: i32 = 16;
const BAR_BORDER: i32 = 2;
const BAR_FILL_X: i32 = BAR_X + BAR_BORDER;
const BAR_FILL_Y: i32 = BAR_Y + BAR_BORDER;
const BAR_FILL_W: u32 = (BAR_W - 2 * BAR_BORDER) as u32;
const BAR_FILL_H: i32 = BAR_H - 2 * BAR_BORDER;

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

/// Continuous progress-bar fill width in pixels (`0..=BAR_FILL_W`) across
/// `hold_ms`: the bar ramps linearly from empty to full over the first 8/9 of
/// the hold (2400 ms of the default 2700 ms) and stays full for the final beat
/// before switching to the dashboard.
pub const fn progress_fill_px(elapsed_ms: u32, hold_ms: u32) -> u32 {
    if hold_ms == 0 {
        return BAR_FILL_W;
    }
    let ramp_ms = hold_ms as u64 * SPLASH_PROGRESS_STEPS as u64
        / (SPLASH_PROGRESS_STEPS as u64 + 1);
    if ramp_ms == 0 {
        return BAR_FILL_W;
    }
    let elapsed = elapsed_ms as u64;
    if elapsed >= ramp_ms {
        BAR_FILL_W
    } else {
        ((elapsed * BAR_FILL_W as u64) / ramp_ms) as u32
    }
}

/// Fill width for a preview snapshot step `0..=8` (each step = 1/8 of the bar).
pub const fn step_fill_px(step: u32) -> u32 {
    let capped = if step > SPLASH_PROGRESS_STEPS {
        SPLASH_PROGRESS_STEPS
    } else {
        step
    };
    capped * BAR_FILL_W / SPLASH_PROGRESS_STEPS
}

pub struct Splash {
    frame: Frame,
    drawn_fill_px: u32,
}

impl Splash {
    pub fn new() -> Self {
        let mut frame = Frame::new();
        draw_kelvin_aperture(&mut frame, MARK_CENTER_X, MARK_CENTER_Y, MARK_SIZE);
        frame.blit_1bpp(WORDMARK_X, WORDMARK_Y, WORDMARK_W, WORDMARK_H, &WORDMARK_BITS, true);
        frame.stroke_rect(BAR_X, BAR_Y, BAR_W, BAR_H, BAR_BORDER, true);
        Self {
            frame,
            drawn_fill_px: 0,
        }
    }

    pub fn step(step: u32) -> Frame {
        let mut splash = Self::new();
        splash.set_fill_px(step_fill_px(step));
        splash.frame
    }

    pub fn frame_for_elapsed(&mut self, elapsed: Duration) -> &[u8] {
        let elapsed_ms = elapsed.as_millis().min(u32::MAX as u128) as u32;
        self.set_fill_px(progress_fill_px(elapsed_ms, SPLASH_HOLD_MS));
        self.frame.bytes()
    }

    pub fn set_fill_px(&mut self, fill_px: u32) {
        let target = fill_px.min(BAR_FILL_W);
        if target == self.drawn_fill_px {
            return;
        }
        let (start, width, white) = if target > self.drawn_fill_px {
            (self.drawn_fill_px, target - self.drawn_fill_px, true)
        } else {
            (target, self.drawn_fill_px - target, false)
        };
        self.frame.fill_rect(
            BAR_FILL_X + start as i32,
            BAR_FILL_Y,
            width as i32,
            BAR_FILL_H,
            white,
        );
        self.drawn_fill_px = target;
    }
}

pub(crate) fn draw_kelvin_aperture(frame: &mut Frame, cx: i32, cy: i32, size: i32) {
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
        for step in 0..=SPLASH_PROGRESS_STEPS {
            let frame = Splash::step(step);
            assert!(frame.is_strict_1bit(), "step {step} must stay strict 1-bit");
        }
    }

    #[test]
    fn splash_step_5_matches_kelv_design_golden_frame() {
        let frame = Splash::step(5);
        assert_eq!(frame.bytes(), GOLDEN_SPLASH_5_RGB565);
    }

    #[test]
    fn splash_layout_is_centered_without_status_text() {
        use crate::protocol::{HEIGHT, WIDTH};

        let frame = Splash::step(5);
        let bytes = frame.bytes();
        let white = |x: i32, y: i32| bytes[(y as usize * WIDTH + x as usize) * 2] == 0xFF;

        // Only three ink bands: mark, wordmark, progress bar. The old
        // STARTING status row (186..=196) is gone and rows 122..=141 are empty.
        let mut bands: Vec<(i32, i32)> = Vec::new();
        let mut start: Option<i32> = None;
        for y in 0..HEIGHT as i32 {
            let occupied = (0..WIDTH as i32).any(|x| white(x, y));
            match (occupied, start) {
                (true, None) => start = Some(y),
                (false, Some(top)) => {
                    bands.push((top, y - 1));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(top) = start {
            bands.push((top, HEIGHT as i32 - 1));
        }
        assert_eq!(bands, vec![(32, 121), (142, 165), (192, 207)]);

        // Equal 32 px margins above and below the composition.
        assert_eq!(bands[0].0, HEIGHT as i32 - 1 - bands[2].1);
        assert_eq!(bands[0].0, 32);

        // Mark, wordmark, and bar are each horizontally centered within 1 px.
        for &(top, bottom) in &bands {
            let mut min_x = WIDTH as i32;
            let mut max_x = -1;
            for y in top..=bottom {
                for x in 0..WIDTH as i32 {
                    if white(x, y) {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                    }
                }
            }
            let center_twice = min_x + max_x;
            assert!(
                (center_twice - (WIDTH as i32 - 1)).abs() <= 1,
                "band rows {top}..={bottom} off-center: x {min_x}..={max_x}"
            );
        }
    }

    #[test]
    fn splash_progress_fills_continuously_and_holds_full() {
        assert_eq!(progress_fill_px(0, SPLASH_HOLD_MS), 0);
        assert_eq!(progress_fill_px(13, SPLASH_HOLD_MS), 0);
        assert_eq!(progress_fill_px(14, SPLASH_HOLD_MS), 1);
        assert_eq!(progress_fill_px(100, SPLASH_HOLD_MS), 7);
        assert_eq!(progress_fill_px(300, SPLASH_HOLD_MS), 23);
        assert_eq!(progress_fill_px(1500, SPLASH_HOLD_MS), 115);
        assert_eq!(progress_fill_px(2399, SPLASH_HOLD_MS), 183);
        assert_eq!(progress_fill_px(2400, SPLASH_HOLD_MS), 184);
        assert_eq!(progress_fill_px(2700, SPLASH_HOLD_MS), 184);
        assert_eq!(progress_fill_px(0, 0), BAR_FILL_W);
        assert_eq!(step_fill_px(0), 0);
        assert_eq!(step_fill_px(5), 115);
        assert_eq!(step_fill_px(8), 184);
        assert_eq!(step_fill_px(99), 184);

        // The fill advances every frame tick rather than snapping to eighths.
        let mut previous = 0;
        for elapsed in (0..=2400).step_by(50) {
            let px = progress_fill_px(elapsed, SPLASH_HOLD_MS);
            assert!(px >= previous);
            if elapsed >= 50 {
                assert!(px > previous, "no fill growth at {elapsed} ms");
            }
            previous = px;
        }
        assert_eq!(previous, BAR_FILL_W);
    }

    #[test]
    fn incremental_and_reset_updates_match_fresh_frames() {
        let mut splash = Splash::new();
        assert_eq!(splash.frame_for_elapsed(Duration::ZERO), Splash::step(0).bytes());
        for step in 1..=SPLASH_PROGRESS_STEPS {
            let elapsed = Duration::from_millis((step * 300) as u64);
            assert_eq!(splash.frame_for_elapsed(elapsed), Splash::step(step).bytes());
        }
        // Frame-time fill positions that are not multiples of 23 px, including
        // a backwards jump to exercise erasing interior columns.
        for elapsed_ms in [0u64, 100, 650, 1250, 2399, 2400, 2700, 100] {
            let frame = splash
                .frame_for_elapsed(Duration::from_millis(elapsed_ms))
                .to_vec();
            let mut fresh = Splash::new();
            fresh.set_fill_px(progress_fill_px(elapsed_ms as u32, SPLASH_HOLD_MS));
            assert_eq!(frame, fresh.frame.bytes(), "mismatch at {elapsed_ms} ms");
        }
        splash.set_fill_px(184);
        assert_eq!(splash.frame.bytes(), Splash::step(8).bytes());
    }
}
