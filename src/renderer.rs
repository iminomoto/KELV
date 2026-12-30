//! Native 1-bit split dashboard renderer.
//!
//! Two 160 px halves (CPU white / GPU black), a black RAM band, and the
//! warning / critical / stale states from
//! `kelv-dashboard-reference/dashboard.html`: unified warn 80°C / critical
//! 95°C, hot-half flip with a 12 px checker frame in warning, full inversion
//! with a banner and 8 px checker frame in critical, and hollow numerals plus a
//! STALE spine when the feed is silent for 5 s. Text uses Bahnschrift Bold rasterized by GDI+ into cached
//! 1-bit bitmaps (only when a string changes); values ease with tweens and a
//! 1 px OLED burn-in shift cycles every 3 minutes.

use crate::frame::Frame;
use crate::sensors::Snapshot;
use crate::text::{FontKind, TextEngine, TextSlot};
use std::time::{Duration, Instant};

const RENDER_PERIOD: Duration = Duration::from_millis(250);

const WARN_AT: f32 = 80.0;
const CRIT_AT: f32 = 95.0;
const STALE_MS: u128 = 5000;
const OLED_SHIFT_SECONDS: f64 = 180.0;
const SHIFT: [(i32, i32); 6] = [(0, 0), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];

const RAM_Y: i32 = 192;
const SPLIT_H: i32 = 192;
const SEG_COUNT: usize = 8;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Main,
    Warning,
    Critical,
    Stale,
}

fn finite(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn load_text(load: Option<f32>) -> String {
    match load.filter(|value| value.is_finite()) {
        Some(value) => format!("{}%", value.round() as i32),
        None => "--%".to_owned(),
    }
}

/// Checker frame: `thick` px bands around (x, y, w, h), `block` px cells
/// alternating black / white (black at even parity, matching the reference).
fn checker_frame(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, thick: i32, block: i32) {
    let mut draw = |px: i32, py: i32| {
        let parity = ((px - x) / block + (py - y) / block) & 1;
        frame.pixel(px, py, parity == 1);
    };
    for py in y..y + thick {
        for px in x..x + w {
            draw(px, py);
        }
    }
    for py in y + h - thick..y + h {
        for px in x..x + w {
            draw(px, py);
        }
    }
    for py in y + thick..y + h - thick {
        for px in x..x + thick {
            draw(px, py);
        }
        for px in x + w - thick..x + w {
            draw(px, py);
        }
    }
}

fn draw_segment_outline(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, ink: bool) {
    frame.fill_rect(x, y, w, 1, ink);
    frame.fill_rect(x, y + h - 1, w, 1, ink);
    frame.fill_rect(x, y, 1, h, ink);
    frame.fill_rect(x + w - 1, y, 1, h, ink);
}

fn draw_segment_dither(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, ink: bool) {
    for py in y + 2..y + h - 2 {
        for px in x + 2..x + w - 2 {
            if ((px + py) / 2) & 1 == 0 {
                frame.pixel(px, py, ink);
            }
        }
    }
}

struct TextLayer {
    engine: Option<TextEngine>,
    heads: [TextSlot; 2],
    loads: [TextSlot; 2],
    temps: [TextSlot; 2],
    units: [TextSlot; 2],
    tags: [TextSlot; 2],
    ram_label: TextSlot,
    ram_pct: TextSlot,
    banner: TextSlot,
    spine: TextSlot,
    zen_label: TextSlot,
    graph_texts: [TextSlot; 8],
}

impl TextLayer {
    fn new() -> Self {
        Self {
            engine: TextEngine::new(),
            heads: std::array::from_fn(|_| TextSlot::new()),
            loads: std::array::from_fn(|_| TextSlot::new()),
            temps: std::array::from_fn(|_| TextSlot::new()),
            units: std::array::from_fn(|_| TextSlot::new()),
            tags: std::array::from_fn(|_| TextSlot::new()),
            ram_label: TextSlot::new(),
            ram_pct: TextSlot::new(),
            banner: TextSlot::new(),
            spine: TextSlot::new(),
            zen_label: TextSlot::new(),
            graph_texts: std::array::from_fn(|_| TextSlot::new()),
        }
    }

    // Drawing helper: slot, engine, frame and ink travel together.
    #[allow(clippy::too_many_arguments)]
    fn set_blit(
        slot: &mut TextSlot,
        engine: &mut TextEngine,
        font: FontKind,
        text: &str,
        x: f32,
        y: f32,
        frame: &mut Frame,
        ink: bool,
        hollow: bool,
    ) {
        slot.set(engine, font, text, x, y);
        if let Some(cache) = slot.cache() {
            if hollow {
                cache.blit_hollow(frame, ink);
            } else {
                cache.blit(frame, ink);
            }
        }
    }

    /// Header: spaced label at the left pad, load right-aligned at the right pad.
    #[allow(clippy::too_many_arguments)]
    fn draw_head(
        &mut self,
        frame: &mut Frame,
        pane: usize,
        label: &str,
        load: &str,
        pad_l: i32,
        pad_r: i32,
        head_y: i32,
        ink: bool,
    ) {
        let Some(engine) = self.engine.as_mut() else {
            frame.text(pad_l, head_y - 12, label, 1, ink);
            frame.text(160 - pad_r - 24, head_y - 12, load, 1, ink);
            return;
        };
        let pane_x = pane as i32 * 160;
        let top = head_y as f32 - 22.0 * 0.76;
        Self::set_blit(
            &mut self.heads[pane],
            engine,
            FontKind::Header,
            label,
            (pane_x + pad_l) as f32,
            top,
            frame,
            ink,
            false,
        );
        let width = self.loads[pane].width(engine, FontKind::Header, load);
        Self::set_blit(
            &mut self.loads[pane],
            engine,
            FontKind::Header,
            load,
            (pane_x + 160 - pad_r) as f32 - width,
            top,
            frame,
            ink,
            false,
        );
    }

    /// Big temperature numeral plus a smaller unit, centered in (area_x, area_w)
    /// with the numeral's top at `baseline - size * 0.76`.
    #[allow(clippy::too_many_arguments)]
    fn draw_temp(
        &mut self,
        frame: &mut Frame,
        pane: usize,
        value: Option<i32>,
        size: f32,
        baseline: i32,
        area_x: i32,
        area_w: i32,
        ink: bool,
        hollow: bool,
        gap: f32,
        unit_bottom: bool,
    ) {
        let Some(engine) = self.engine.as_mut() else {
            let text = match value {
                Some(v) => v.to_string(),
                None => "--".to_owned(),
            };
            frame.centered_text(area_x + area_w / 2, baseline - 40, &text, 3, ink);
            return;
        };
        let (font, unit_font) = match (size, value.map(|v| v.to_string().len())) {
            (_, Some(3)) => (FontKind::Temp72, FontKind::Unit72),
            (92.0, _) => (FontKind::Temp92, FontKind::Unit92),
            (86.0, _) => (FontKind::Temp86, FontKind::Unit86),
            (80.0, _) => (FontKind::Temp80, FontKind::Unit80),
            _ => (FontKind::Temp92, FontKind::Unit92),
        };
        let text = value.map_or("--".to_owned(), |v| v.to_string());
        let top = baseline as f32 - size * 0.76;
        let num_w = self.temps[pane].width(engine, font, &text);
        let unit_w = self.units[pane].width(engine, unit_font, "°C");
        let has_unit = value.is_some();
        let total = if has_unit {
            num_w + gap + unit_w
        } else {
            num_w
        };
        let x = (area_x as f32 + (area_w as f32 - total) / 2.0).max(area_x as f32);
        Self::set_blit(
            &mut self.temps[pane],
            engine,
            font,
            &text,
            x,
            top,
            frame,
            ink,
            hollow,
        );
        if has_unit {
            // Bottom-aligned: measured ink bottom of the digits is baseline + 30,
            // and the unit ink is 21 px tall starting ~11 px below its y, so
            // y = baseline - 2 puts the unit bottom on the digits' bottom.
            let unit_top = if unit_bottom {
                // Bahnschrift unit ink is 21 px tall starting 3 px below y, and
                // the digits' ink bottom is baseline + 3, so baseline - 20
                // puts the unit bottom on the digits' bottom.
                baseline as f32 - 20.0
            } else {
                top
            };
            Self::set_blit(
                &mut self.units[pane],
                engine,
                unit_font,
                "°C",
                x + num_w + gap,
                unit_top,
                frame,
                ink,
                hollow,
            );
        }
    }

    fn draw_ram_band(&mut self, frame: &mut Frame, pct: i32, inverted: bool, stale: bool, inset: bool) {
        let (bg, fg) = if inverted { (true, false) } else { (false, true) };
        frame.fill_rect(0, RAM_Y, 320, 240 - RAM_Y, bg);
        let label_x = if inset { 18 } else { 12 };
        let pct_right_x = 144;
        let (sx, sw, sy, sh) = if inset {
            (154, 15, RAM_Y + 10, 20)
        } else {
            (152, 16, RAM_Y + 13, 22)
        };
        // Baseline anchored 8.7 px below the segment bar's center, using the
        // same 0.76 ascent heuristic as the headers, so the ink of the 22 px
        // text is perfectly centered on the segments.
        let baseline = (sy + sh / 2) as f32 + 8.7;
        let top = baseline - 22.0 * 0.76;

        if let Some(engine) = self.engine.as_mut() {
            Self::set_blit(
                &mut self.ram_label,
                engine,
                FontKind::RamLabel,
                "R A M",
                label_x as f32,
                top,
                frame,
                fg,
                false,
            );
            let text = format!("{}%", pct);
            let width = self.ram_pct.width(engine, FontKind::RamPct, &text);
            Self::set_blit(
                &mut self.ram_pct,
                engine,
                FontKind::RamPct,
                &text,
                pct_right_x as f32 - width,
                top,
                frame,
                fg,
                false,
            );
        } else {
            frame.text(label_x, top as i32, "RAM", 1, fg);
            frame.text(pct_right_x - 24, top as i32, &format!("{pct}%"), 1, fg);
        }

        let filled = ((pct as f32 / 100.0 * SEG_COUNT as f32).round() as usize).min(SEG_COUNT);
        for i in 0..SEG_COUNT {
            let x = sx + i as i32 * (sw + 4);
            if i < filled {
                if stale {
                    draw_segment_outline(frame, x, sy, sw, sh, fg);
                    draw_segment_dither(frame, x, sy, sw, sh, fg);
                } else {
                    frame.fill_rect(x, sy, sw, sh, fg);
                }
            } else {
                draw_segment_outline(frame, x, sy, sw, sh, fg);
            }
        }
    }

    fn draw_tag(&mut self, frame: &mut Frame, pane: usize, text: &str, ink: bool) {
        let Some(engine) = self.engine.as_mut() else {
            frame.centered_text(pane as i32 * 160 + 80, 157, text, 1, ink);
            return;
        };
        let width = self.tags[pane].width(engine, FontKind::Tag, text);
        Self::set_blit(
            &mut self.tags[pane],
            engine,
            FontKind::Tag,
            text,
            (pane as i32 * 160) as f32 + 80.0 - width / 2.0,
            169.0 - 16.0 * 0.76,
            frame,
            ink,
            false,
        );
    }

    fn draw_banner(&mut self, frame: &mut Frame, text: &str, ink: bool) {
        let Some(engine) = self.engine.as_mut() else {
            frame.centered_text(160, 14, text, 1, ink);
            return;
        };
        let width = self.banner.width(engine, FontKind::Banner, text);
        Self::set_blit(
            &mut self.banner,
            engine,
            FontKind::Banner,
            text,
            160.0 - width / 2.0,
            27.0 - 17.0 * 0.76,
            frame,
            ink,
            false,
        );
    }

    fn draw_spine(&mut self, frame: &mut Frame, text: &str) {
        frame.fill_rect(147, 48, 26, 128, true);
        frame.stroke_rect(147, 48, 26, 128, 2, false);
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        self.spine.set(engine, FontKind::Stale, text, 0.0, 0.0);
        if let Some(cache) = self.spine.cache() {
            cache.blit_rotated(frame, 160, 112, false);
        }
    }
}

struct Tween {
    from: f32,
    target: f32,
    started: Option<Instant>,
    duration: f32,
    css_ease: bool,
}

impl Tween {
    fn new() -> Self {
        Self {
            from: 0.0,
            target: 0.0,
            started: None,
            duration: 0.0,
            css_ease: false,
        }
    }

    fn set(&mut self, target: f32) {
        self.from = target;
        self.target = target;
        self.started = None;
        self.duration = 0.0;
    }

    fn push(&mut self, target: f32, now: Instant, duration: f32, css_ease: bool) {
        self.from = self.value(now);
        self.target = target;
        self.started = Some(now);
        self.duration = duration;
        self.css_ease = css_ease;
    }

    fn value(&self, now: Instant) -> f32 {
        let Some(started) = self.started else {
            return self.target;
        };
        if self.duration <= 0.0 {
            return self.target;
        }
        let t = (now.saturating_duration_since(started).as_secs_f32() / self.duration).clamp(0.0, 1.0);
        let eased = if self.css_ease {
            css_bezier(t)
        } else {
            1.0 - (1.0 - t).powi(3)
        };
        self.from + (self.target - self.from) * eased
    }
}

/// cubic-bezier(.22, 1, .36, 1): solve x(u)=t, then evaluate y(u).
fn css_bezier(t: f32) -> f32 {
    let mut u = t;
    for _ in 0..4 {
        let v = 1.0 - u;
        let x = 3.0 * v * v * u * 0.22 + 3.0 * v * u * u * 0.36 + u * u * u;
        let dx = 3.0 * v * v * 0.22 + 6.0 * v * u * (0.36 - 0.22) + 3.0 * u * u * (1.0 - 0.36);
        if dx.abs() < 1e-6 {
            break;
        }
        u -= (x - t) / dx;
        u = u.clamp(0.0, 1.0);
    }
    let w = 1.0 - u;
    3.0 * w * w * u + 3.0 * w * u * u + u * u * u
}

struct SplitOpts {
    top: i32,
    cpu_bg_white: bool,
    gpu_bg_white: bool,
    cpu_size: f32,
    gpu_size: f32,
    cpu_baseline: i32,
    gpu_baseline: i32,
    cpu_area_x: i32,
    cpu_area_w: i32,
    gpu_area_x: i32,
    gpu_area_w: i32,
    cpu_pad_l: i32,
    cpu_pad_r: i32,
    gpu_pad_l: i32,
    gpu_pad_r: i32,
    head_y: i32,
    ram_inverted: bool,
    ram_inset: bool,
    hollow: bool,
    ram_stale: bool,
}

impl SplitOpts {
    fn main() -> Self {
        Self {
            top: 0,
            cpu_bg_white: true,
            gpu_bg_white: false,
            cpu_size: 92.0,
            gpu_size: 92.0,
            cpu_baseline: 154,
            gpu_baseline: 154,
            cpu_area_x: 12,
            cpu_area_w: 136,
            gpu_area_x: 172,
            gpu_area_w: 136,
            cpu_pad_l: 12,
            cpu_pad_r: 12,
            gpu_pad_l: 12,
            gpu_pad_r: 12,
            head_y: 32,
            ram_inverted: false,
            ram_inset: false,
            hollow: false,
            ram_stale: false,
        }
    }
}

pub struct Dashboard {
    frame: Frame,
    text: TextLayer,
    started: Instant,
    next_render: Option<Instant>,
    last_push: Instant,
    cpu_text: Tween,
    gpu_text: Tween,
    ram_text: Tween,
    cpu_target: f32,
    gpu_target: f32,
    ram_target: f32,
    cpu_missing: bool,
    gpu_missing: bool,
    cpu_load: Option<f32>,
    gpu_load: Option<f32>,
    renders: u64,
    total_render_time: Duration,
    max_render_time: Duration,
}

impl Dashboard {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            frame: Frame::new(),
            text: TextLayer::new(),
            started: now,
            next_render: None,
            last_push: now,
            cpu_text: Tween::new(),
            gpu_text: Tween::new(),
            ram_text: Tween::new(),
            cpu_target: 0.0,
            gpu_target: 0.0,
            ram_target: 0.0,
            cpu_missing: true,
            gpu_missing: true,
            cpu_load: None,
            gpu_load: None,
            renders: 0,
            total_render_time: Duration::ZERO,
            max_render_time: Duration::ZERO,
        }
    }

    /// Sets new sensor targets. Existing values ease toward them unless immediate is true.
    pub fn push(&mut self, snapshot: &Snapshot, immediate: bool) {
        let now = Instant::now();
        self.last_push = now;
        let cpu_opt = snapshot.cpu_c.filter(|value| value.is_finite());
        let gpu_opt = snapshot.gpu_c.filter(|value| value.is_finite());
        let cpu = finite(cpu_opt.unwrap_or(0.0));
        let gpu = finite(gpu_opt.unwrap_or(0.0));
        let ram = finite(snapshot.ram_pct).clamp(0.0, 100.0);

        self.cpu_target = cpu;
        self.gpu_target = gpu;
        self.ram_target = ram;
        self.cpu_missing = cpu_opt.is_none();
        self.gpu_missing = gpu_opt.is_none();
        self.cpu_load = snapshot.cpu_load.filter(|value| value.is_finite());
        self.gpu_load = snapshot.gpu_load.filter(|value| value.is_finite());

        if immediate {
            self.cpu_text.set(cpu);
            self.gpu_text.set(gpu);
            self.ram_text.set(ram);
        } else {
            self.cpu_text.push(cpu, now, 1.0, false);
            self.gpu_text.push(gpu, now, 1.0, false);
            self.ram_text.push(ram, now, 1.4, true);
        }
    }

    fn state(&self, now: Instant) -> State {
        if now.saturating_duration_since(self.last_push).as_millis() >= STALE_MS {
            return State::Stale;
        }
        let max = self.cpu_target.max(self.gpu_target);
        if max >= CRIT_AT {
            State::Critical
        } else if max >= WARN_AT {
            State::Warning
        } else {
            State::Main
        }
    }

    /// Draws at most four times per second and otherwise returns the cached frame.
    pub fn render(&mut self) -> &[u8] {
        let now = Instant::now();
        if let Some(next) = self.next_render {
            if now < next {
                return self.frame.bytes();
            }
        }

        let render_started = Instant::now();
        self.draw(now);
        let elapsed = render_started.elapsed();
        self.renders += 1;
        self.total_render_time += elapsed;
        self.max_render_time = self.max_render_time.max(elapsed);

        let mut next = self.next_render.unwrap_or(now);
        while next <= now {
            next += RENDER_PERIOD;
        }
        self.next_render = Some(next);
        self.frame.bytes()
    }

    pub fn stats(&self) -> (u64, Duration, Duration) {
        (self.renders, self.total_render_time, self.max_render_time)
    }

    /// Forces the next `render` call to redraw instead of using the cached frame.
    pub fn invalidate(&mut self) {
        self.next_render = None;
    }

    fn draw(&mut self, now: Instant) {
        self.frame.clear();
        let seconds = self.started.elapsed().as_secs_f64();

        // Subtle burn-in shift, cycling through six 1 px offsets every 3 minutes.
        let shift = ((seconds / OLED_SHIFT_SECONDS) as usize) % SHIFT.len();
        self.frame.set_offset(SHIFT[shift].0, SHIFT[shift].1);

        let cpu_value = self.cpu_text.value(now);
        let gpu_value = self.gpu_text.value(now);
        let ram_value = self.ram_text.value(now);
        let state = self.state(now);
        let cpu_hot = self.cpu_target >= WARN_AT;
        let gpu_hot = self.gpu_target >= WARN_AT;

        match state {
            State::Main => {
                self.draw_split(&SplitOpts::main(), cpu_value, gpu_value, ram_value);
            }
            State::Warning => {
                let mut opts = SplitOpts::main();
                opts.cpu_bg_white = !cpu_hot;
                opts.gpu_bg_white = gpu_hot;
                opts.cpu_size = if cpu_hot { 86.0 } else { 92.0 };
                opts.gpu_size = if gpu_hot { 86.0 } else { 92.0 };
                opts.cpu_baseline = if cpu_hot { 140 } else { 154 };
                opts.gpu_baseline = if gpu_hot { 140 } else { 154 };
                opts.cpu_pad_l = if cpu_hot { 20 } else { 12 };
                opts.cpu_pad_r = if cpu_hot { 20 } else { 12 };
                opts.gpu_pad_l = if gpu_hot { 20 } else { 12 };
                opts.gpu_pad_r = if gpu_hot { 20 } else { 12 };
                opts.head_y = if cpu_hot || gpu_hot { 40 } else { 32 };
                opts.cpu_area_x = if cpu_hot { 20 } else { 12 };
                opts.cpu_area_w = if cpu_hot { 120 } else { 136 };
                opts.gpu_area_x = if gpu_hot { 180 } else { 172 };
                opts.gpu_area_w = if gpu_hot { 120 } else { 136 };
                self.draw_split(&opts, cpu_value, gpu_value, ram_value);
                let tag = format!("▲ OVER {}°C", WARN_AT as i32);
                if cpu_hot {
                    checker_frame(&mut self.frame, 0, 0, 160, SPLIT_H, 12, 4);
                    self.text.draw_tag(&mut self.frame, 0, &tag, true);
                }
                if gpu_hot {
                    checker_frame(&mut self.frame, 160, 0, 160, SPLIT_H, 12, 4);
                    self.text.draw_tag(&mut self.frame, 1, &tag, false);
                }
            }
            State::Critical => {
                let mut opts = SplitOpts::main();
                opts.top = 34;
                opts.cpu_bg_white = false;
                opts.gpu_bg_white = true;
                opts.cpu_size = 80.0;
                opts.gpu_size = 80.0;
                opts.cpu_baseline = 162;
                opts.gpu_baseline = 162;
                opts.cpu_area_x = 16;
                opts.gpu_area_x = 168;
                opts.cpu_pad_l = 18;
                opts.cpu_pad_r = 12;
                opts.gpu_pad_l = 12;
                opts.gpu_pad_r = 18;
                opts.head_y = 28;
                opts.ram_inverted = true;
                opts.ram_inset = true;
                self.draw_split(&opts, cpu_value, gpu_value, ram_value);
                let blink = (now.saturating_duration_since(self.started).as_millis() / 500) % 2 == 1;
                self.frame.fill_rect(0, 8, 320, 26, blink);
                self.text.draw_banner(
                    &mut self.frame,
                    &format!("!! CRITICAL · OVER {}°C", CRIT_AT as i32),
                    !blink,
                );
                checker_frame(&mut self.frame, 0, 0, 320, 240, 8, 4);
            }
            State::Stale => {
                let mut opts = SplitOpts::main();
                opts.cpu_size = 86.0;
                opts.gpu_size = 86.0;
                opts.cpu_baseline = 152;
                opts.gpu_baseline = 152;
                opts.cpu_area_x = 8;
                opts.cpu_area_w = 132;
                opts.gpu_area_x = 180;
                opts.gpu_area_w = 132;
                opts.hollow = true;
                opts.ram_stale = true;
                self.draw_split(&opts, cpu_value, gpu_value, ram_value);
                let age = now.saturating_duration_since(self.last_push).as_secs();
                self.text.draw_spine(
                    &mut self.frame,
                    &format!("STALE {}:{}s", age / 60, age % 60),
                );
            }
        }
        // Seal the 1 px seams the burn-in shift leaves at the panel edges.
        self.frame.seal_edges();
    }

    fn draw_split(&mut self, opts: &SplitOpts, cpu_value: f32, gpu_value: f32, ram_value: f32) {
        self.frame.fill_rect(0, opts.top, 160, SPLIT_H - opts.top, opts.cpu_bg_white);
        self.frame.fill_rect(160, opts.top, 160, SPLIT_H - opts.top, opts.gpu_bg_white);
        let cpu_ink = !opts.cpu_bg_white;
        let gpu_ink = !opts.gpu_bg_white;

        self.text.draw_head(
            &mut self.frame,
            0,
            "C P U",
            &load_text(self.cpu_load),
            opts.cpu_pad_l,
            opts.cpu_pad_r,
            opts.top + opts.head_y,
            cpu_ink,
        );
        self.text.draw_head(
            &mut self.frame,
            1,
            "G P U",
            &load_text(self.gpu_load),
            opts.gpu_pad_l,
            opts.gpu_pad_r,
            opts.top + opts.head_y,
            gpu_ink,
        );

        self.text.draw_temp(
            &mut self.frame,
            0,
            if self.cpu_missing { None } else { Some(cpu_value.round() as i32) },
            opts.cpu_size,
            opts.cpu_baseline,
            opts.cpu_area_x,
            opts.cpu_area_w,
            cpu_ink,
            opts.hollow,
            (opts.cpu_size * 0.06).round().max(4.0),
            false,
        );
        self.text.draw_temp(
            &mut self.frame,
            1,
            if self.gpu_missing { None } else { Some(gpu_value.round() as i32) },
            opts.gpu_size,
            opts.gpu_baseline,
            opts.gpu_area_x,
            opts.gpu_area_w,
            gpu_ink,
            opts.hollow,
            (opts.gpu_size * 0.06).round().max(4.0),
            false,
        );

        self.text.draw_ram_band(
            &mut self.frame,
            ram_value.round() as i32,
            opts.ram_inverted,
            opts.ram_stale,
            opts.ram_inset,
        );
    }
}

/// Zen view: "ZEN MODE" header + divider, one CPU temperature with a
/// bottom-aligned °C unit, no logo, no meters, no split halves, no RAM band.
/// Mirrors the `11-zen` mockup.
pub struct ZenView {
    frame: Frame,
    text: TextLayer,
    started: Instant,
    next_render: Option<Instant>,
    cpu_text: Tween,
    cpu_target: f32,
    cpu_missing: bool,
}

impl ZenView {
    pub fn new() -> Self {
        Self {
            frame: Frame::new(),
            text: TextLayer::new(),
            started: Instant::now(),
            next_render: None,
            cpu_text: Tween::new(),
            cpu_target: 0.0,
            cpu_missing: true,
        }
    }

    pub fn push(&mut self, snapshot: &Snapshot, immediate: bool) {
        let cpu_opt = snapshot.cpu_c.filter(|value| value.is_finite());
        self.cpu_target = finite(cpu_opt.unwrap_or(0.0));
        self.cpu_missing = cpu_opt.is_none();
        if immediate {
            self.cpu_text.set(self.cpu_target);
        } else {
            self.cpu_text.push(self.cpu_target, Instant::now(), 1.0, false);
        }
    }

    /// Draws at most four times per second and otherwise returns the cached frame.
    pub fn render(&mut self) -> &[u8] {
        let now = Instant::now();
        if let Some(next) = self.next_render {
            if now < next {
                return self.frame.bytes();
            }
        }
        self.draw(now);
        let mut next = self.next_render.unwrap_or(now);
        while next <= now {
            next += RENDER_PERIOD;
        }
        self.next_render = Some(next);
        self.frame.bytes()
    }

    fn draw(&mut self, now: Instant) {
        self.frame.clear();
        let seconds = self.started.elapsed().as_secs_f64();
        let shift = ((seconds / OLED_SHIFT_SECONDS) as usize) % SHIFT.len();
        self.frame.set_offset(SHIFT[shift].0, SHIFT[shift].1);

        // Letter-spaced "ZEN MODE" header at the top.
        if let Some(engine) = self.text.engine.as_mut() {
            let chars: Vec<char> = "ZEN MODE".chars().collect();
            let widths: Vec<f32> = chars
                .iter()
                .map(|c| self.text.zen_label.width(engine, FontKind::Tag, &c.to_string()))
                .collect();
            // 11.7 px gaps: header ink spans ~136 px, matching the widest
            // reading ("100 °C"); lowered to sit closer to the reading.
            let total: f32 = widths.iter().sum::<f32>() + 11.7 * (chars.len() - 1) as f32;
            let mut x = 160.0 - total / 2.0;
            for (c, w) in chars.iter().zip(&widths) {
                TextLayer::set_blit(
                    &mut self.text.zen_label,
                    engine,
                    FontKind::Tag,
                    &c.to_string(),
                    x,
                    46.0,
                    &mut self.frame,
                    true,
                    false,
                );
                x += w + 11.7;
            }
        } else {
            self.frame.centered_text(160, 46, "ZEN MODE", 1, true);
        }
        // Divider line under the header, closer to the reading.
        self.frame.fill_rect(48, 80, 224, 1, true);
        let value = if self.cpu_missing {
            None
        } else {
            Some(self.cpu_text.value(now).round() as i32)
        };
        // °C unit bottom-aligned with the digits, tight against them.
        // Baseline 173: measured digits ink is 111..176 (center 143);
        // shorter glyphs ("1") keep the same bottom, so the reading never
        // jumps vertically as the value changes.
        // area_x -2: measured-width centering puts the ink 2 px right of the
        // header center; shifting left aligns the reading under the header.
        self.text.draw_temp(&mut self.frame, 0, value, 92.0, 173, -2, 320, true, false, 2.0, true);
        self.frame.seal_edges();
    }
}

/// Maps a temperature to a graph row, matching the `10-graph` mockup:
/// 30°C at the baseline (y 204), 100°C at the top (y 48).
fn temp_to_graph_y(c: i32) -> i32 {
    let c = c.clamp(30, 100);
    (204.0 - ((c - 30) as f32 / 70.0) * 156.0).round() as i32
}

/// Draws a thick line by stamping a square brush along the dominant axis.
fn draw_thick_line(
    frame: &mut Frame,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    thick: i32,
    ink: bool,
) {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let steps = dx.abs().max(dy.abs()).max(1.0) as i32;
    let half = thick / 2;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let cx = (x1 + dx * t).round() as i32;
        let cy = (y1 + dy * t).round() as i32;
        frame.fill_rect(cx - half, cy - half, thick, thick, ink);
    }
}

/// Fills a disc of radius `r` centred at (cx, cy).
fn fill_disc(frame: &mut Frame, cx: i32, cy: i32, r: i32, ink: bool) {
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                frame.pixel(cx + dx, cy + dy, ink);
            }
        }
    }
}

/// Graph view: white panel, CPU/GPU legend chips, 40/60/80 gridlines with a
/// dashed THR 80, a solid CPU trace and a dashed GPU trace with a white
/// crossing halo, and distinct endpoint markers. Mirrors the `10-graph` mockup.
pub struct GraphView {
    frame: Frame,
    text: TextLayer,
    started: Instant,
    next_render: Option<Instant>,
    history: std::collections::VecDeque<(Option<i32>, Option<i32>)>,
    last_sample: Instant,
}

impl GraphView {
    pub fn new() -> Self {
        Self {
            frame: Frame::new(),
            text: TextLayer::new(),
            started: Instant::now(),
            next_render: None,
            history: std::collections::VecDeque::new(),
            last_sample: Instant::now(),
        }
    }

    /// Appends a sample every 5 s (12 samples span 60 s, 23 px apart,
    /// ending at x 301 — exactly the mockup). The first push is immediate.
    pub fn push(&mut self, snapshot: &Snapshot, immediate: bool) {
        let now = Instant::now();
        if !immediate && now < self.last_sample + Duration::from_secs(5) {
            return;
        }
        self.last_sample = now;
        let cpu = snapshot.cpu_c.filter(|v| v.is_finite()).map(|v| v.round() as i32);
        let gpu = snapshot.gpu_c.filter(|v| v.is_finite()).map(|v| v.round() as i32);
        self.history.push_back((cpu, gpu));
        while self.history.len() > 12 {
            self.history.pop_front();
        }
    }

    /// Draws at most four times per second and otherwise returns the cached frame.
    pub fn render(&mut self) -> &[u8] {
        let now = Instant::now();
        if let Some(next) = self.next_render {
            if now < next {
                return self.frame.bytes();
            }
        }
        self.draw();
        let mut next = self.next_render.unwrap_or(now);
        while next <= now {
            next += RENDER_PERIOD;
        }
        self.next_render = Some(next);
        self.frame.bytes()
    }

    fn graph_text(&mut self, slot: usize, text: &str, x: f32, y: f32, ink: bool) {
        if let Some(engine) = self.text.engine.as_mut() {
            TextLayer::set_blit(
                &mut self.text.graph_texts[slot],
                engine,
                FontKind::Tag,
                text,
                x,
                y,
                &mut self.frame,
                ink,
                false,
            );
        } else {
            self.frame.text(x as i32, y as i32, text, 1, ink);
        }
    }

    fn draw(&mut self) {
        self.frame.clear();
        let seconds = self.started.elapsed().as_secs_f64();
        let shift = ((seconds / OLED_SHIFT_SECONDS) as usize) % SHIFT.len();
        self.frame.set_offset(SHIFT[shift].0, SHIFT[shift].1);

        // White panel.
        self.frame.fill_rect(0, 0, 320, 240, true);

        let last_cpu = self.history.back().and_then(|(c, _)| *c);
        let last_gpu = self.history.back().and_then(|(_, g)| *g);

        // Legend chips: CPU black-on-white outlined, GPU white-on-black solid.
        self.frame.stroke_rect(8, 8, 79, 27, 2, false);
        self.frame.fill_rect(94, 8, 79, 27, false);
        // Chip labels centred in the chips (16 px Tag, ink ~10 px tall).
        let cpu_label = last_cpu.map(|v| format!("CPU {v}\u{00B0}")).unwrap_or_else(|| "CPU --\u{00B0}".to_owned());
        let gpu_label = last_gpu.map(|v| format!("GPU {v}\u{00B0}")).unwrap_or_else(|| "GPU --\u{00B0}".to_owned());
        // Centre the labels by measuring with the first slot, then blit both.
        let (cpu_x, gpu_x) = if let Some(engine) = self.text.engine.as_mut() {
            let w0 = self.text.graph_texts[0].width(engine, FontKind::Tag, &cpu_label);
            let w1 = self.text.graph_texts[1].width(engine, FontKind::Tag, &gpu_label);
            (47.5 - w0 / 2.0, 133.5 - w1 / 2.0)
        } else {
            (47.5, 133.5)
        };
        self.graph_text(0, &cpu_label, cpu_x, 16.0, false);
        self.graph_text(1, &gpu_label, gpu_x, 16.0, true);
        // "-60S" right-aligned at the top right.
        let x60 = if let Some(engine) = self.text.engine.as_mut() {
            304.0 - self.text.graph_texts[2].width(engine, FontKind::Tag, "-60S")
        } else {
            304.0
        };
        self.graph_text(2, "-60S", x60, 16.0, false);

        // Gridlines at 40, 60, 80 C (80 dashed, dash 10 / gap 6, 2 px).
        let y40 = temp_to_graph_y(40);
        let y60 = temp_to_graph_y(60);
        let y80 = temp_to_graph_y(80);
        self.frame.fill_rect(48, y40, 256, 1, false);
        self.frame.fill_rect(48, y60, 256, 1, false);
        for x in 48..=303 {
            if ((x - 48) % 16) < 10 {
                self.frame.fill_rect(x, y80, 1, 2, false);
            }
        }
        // Axis labels, right-aligned at x 40, ink ~10 px tall.
        let x40 = if let Some(engine) = self.text.engine.as_mut() {
            40.0 - self.text.graph_texts[3].width(engine, FontKind::Tag, "40")
        } else {
            40.0
        };
        self.graph_text(3, "40", x40, y40 as f32 - 5.0, false);
        let x60_l = if let Some(engine) = self.text.engine.as_mut() {
            40.0 - self.text.graph_texts[4].width(engine, FontKind::Tag, "60")
        } else {
            40.0
        };
        self.graph_text(4, "60", x60_l, y60 as f32 - 5.0, false);
        let x80_l = if let Some(engine) = self.text.engine.as_mut() {
            40.0 - self.text.graph_texts[5].width(engine, FontKind::Tag, "80")
        } else {
            40.0
        };
        self.graph_text(5, "80", x80_l, y80 as f32 - 5.0, false);
        // "THR 80°" right-aligned above the 80 line, bottom at y80 - 6.
        let thr_x = if let Some(engine) = self.text.engine.as_mut() {
            303.0 - self.text.graph_texts[6].width(engine, FontKind::Tag, "THR 80\u{00B0}")
        } else {
            303.0
        };
        self.graph_text(6, "THR 80\u{00B0}", thr_x, y80 as f32 - 16.0, false);
        // Bottom axis labels (top-anchored at y 214).
        self.graph_text(7, "60S AGO", 48.0, 214.0, false);
        let now_x = if let Some(engine) = self.text.engine.as_mut() {
            303.0 - self.text.graph_texts[7].width(engine, FontKind::Tag, "NOW")
        } else {
            303.0
        };
        // Reuse slot 7 for "NOW" after "60S AGO" was drawn with it; use a
        // separate pass via the fallback path would clash, so draw "NOW"
        // with the same slot after the other label is already on the frame.
        self.graph_text(7, "NOW", now_x, 214.0, false);

        // 30 C baseline (y 204, 2 px).
        self.frame.fill_rect(48, 204, 256, 2, false);

        // Traces: CPU solid 4 px, GPU dashed 4 px with 6 px white halo.
        let points: Vec<(Option<i32>, Option<i32>)> = self.history.iter().copied().collect();
        for i in 0..points.len().saturating_sub(1) {
            let (cpu_a, gpu_a) = points[i];
            let (cpu_b, gpu_b) = points[i + 1];
            let x_a = 48 + i as i32 * 23;
            let x_b = 48 + (i + 1) as i32 * 23;
            if let (Some(a), Some(b)) = (cpu_a, cpu_b) {
                draw_thick_line(
                    &mut self.frame,
                    x_a as f32,
                    temp_to_graph_y(a) as f32,
                    x_b as f32,
                    temp_to_graph_y(b) as f32,
                    4,
                    false,
                );
            }
            if let (Some(a), Some(b)) = (gpu_a, gpu_b) {
                let y_a = temp_to_graph_y(a) as f32;
                let y_b = temp_to_graph_y(b) as f32;
                let seg_len = ((x_b - x_a) as f32).hypot(y_b - y_a);
                let mut d = 0.0;
                while d < seg_len {
                    let d_end = (d + 8.0).min(seg_len);
                    let t0 = d / seg_len;
                    let t1 = d_end / seg_len;
                    let sx = x_a as f32 + (x_b - x_a) as f32 * t0;
                    let sy = y_a + (y_b - y_a) * t0;
                    let ex = x_a as f32 + (x_b - x_a) as f32 * t1;
                    let ey = y_a + (y_b - y_a) * t1;
                    draw_thick_line(&mut self.frame, sx, sy, ex, ey, 6, true);
                    draw_thick_line(&mut self.frame, sx, sy, ex, ey, 4, false);
                    d += 14.0;
                }
            }
        }

        // Endpoint markers at NOW (x = 48 + (n-1)*23).
        if let Some((cpu, gpu)) = self.history.back().copied() {
            let end_x = 48 + (self.history.len() - 1) as i32 * 23;
            if let Some(c) = cpu {
                let cy = temp_to_graph_y(c);
                fill_disc(&mut self.frame, end_x, cy, 7, true);
                fill_disc(&mut self.frame, end_x, cy, 6, false);
                fill_disc(&mut self.frame, end_x, cy, 2, true);
            }
            if let Some(g) = gpu {
                let gy = temp_to_graph_y(g);
                self.frame.fill_rect(end_x - 6, gy - 6, 13, 13, true);
                self.frame.fill_rect(end_x - 5, gy - 5, 11, 11, false);
                self.frame.fill_rect(end_x - 2, gy - 2, 5, 5, true);
            }
        }

        self.frame.seal_edges();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(cpu: Option<f32>, gpu: Option<f32>, ram_pct: f32) -> Snapshot {
        Snapshot {
            cpu_c: cpu,
            gpu_c: gpu,
            ram_pct,
            ram_used_gb: 8.3,
            ram_total_gb: 31.9,
            gpu_name: Some("NVIDIA GeForce RTX 5070".into()),
            ..Snapshot::default()
        }
    }

    #[test]
    fn frame_is_exact_and_strict_1bit() {
        let mut dashboard = Dashboard::new();
        let sample = snapshot(None, Some(62.0), 52.0);
        dashboard.push(&sample, true);
        dashboard.invalidate();
        let frame_pointer = {
            let frame = dashboard.render();
            assert_eq!(frame.len(), crate::protocol::FRAME_BYTES);
            frame.as_ptr()
        };
        assert!(dashboard.frame.is_strict_1bit());
        assert!(std::ptr::eq(frame_pointer, dashboard.frame.bytes().as_ptr()));
    }

    #[test]
    fn states_stay_strict_1bit() {
        let mut dashboard = Dashboard::new();
        for (cpu, gpu, ram) in [(53.0, 44.0, 38.0), (82.0, 78.0, 43.0), (101.0, 90.0, 95.0), (150.0, 101.4, 100.0)] {
            dashboard.push(&snapshot(Some(cpu), Some(gpu), ram), true);
            dashboard.invalidate();
            assert_eq!(dashboard.render().len(), crate::protocol::FRAME_BYTES);
            assert!(dashboard.frame.is_strict_1bit());
        }
    }

    #[test]
    fn missing_sensors_render_strict_1bit() {
        let mut dashboard = Dashboard::new();
        dashboard.push(&snapshot(None, None, 0.0), true);
        dashboard.invalidate();
        dashboard.render();
        assert!(dashboard.frame.is_strict_1bit());
    }

    #[test]
    fn warning_flips_hot_half_with_checker_frame() {
        let mut dashboard = Dashboard::new();
        dashboard.push(&snapshot(Some(82.0), Some(44.0), 38.0), true);
        dashboard.invalidate();
        dashboard.render();
        // Checker frame: pixels 0..4 black (even parity), pixel 4 white.
        assert_eq!(dashboard.frame.bytes()[0], 0x00);
        assert_eq!(dashboard.frame.bytes()[8], 0xFF);
    }

    #[test]
    fn stale_after_five_seconds() {
        let mut dashboard = Dashboard::new();
        dashboard.push(&snapshot(Some(53.0), Some(44.0), 38.0), true);
        dashboard.last_push = Instant::now() - Duration::from_secs(6);
        dashboard.invalidate();
        dashboard.render();
        assert!(dashboard.frame.is_strict_1bit());
        // Spine band interior (x=149, y=50) is white.
        let index = (50usize * 320 + 149) * 2;
        assert_eq!(dashboard.frame.bytes()[index], 0xFF);
    }

    #[test]
    fn temp_text_redraws_when_value_changes() {
        let mut layer = TextLayer::new();
        let mut first = Frame::new();
        layer.draw_temp(&mut first, 0, Some(40), 92.0, 154, 12, 136, true, false, 6.0, false);
        let mut second = Frame::new();
        layer.draw_temp(&mut second, 0, Some(41), 92.0, 154, 12, 136, true, false, 6.0, false);
        let ink = |frame: &Frame| frame.bytes().iter().filter(|b| **b != 0).count();
        assert!(ink(&first) > 0, "first temp drew no ink");
        assert_ne!(first.bytes(), second.bytes());
    }

    #[test]
    fn tween_reaches_target() {
        let now = Instant::now();
        let mut tween = Tween::new();
        tween.set(50.0);
        assert_eq!(tween.value(now), 50.0);
        tween.push(100.0, now, 1.0, false);
        assert_eq!(tween.value(now), 50.0);
        assert!((tween.value(now + Duration::from_secs(2)) - 100.0).abs() < 1e-4);
        let mut css = Tween::new();
        css.set(0.0);
        css.push(10.0, now, 1.4, true);
        assert!((css.value(now + Duration::from_secs(2)) - 10.0).abs() < 1e-4);
    }

    #[test]
    fn seal_edges_fills_every_shifted_edge() {
        for (dx, dy) in SHIFT {
            let mut frame = Frame::new();
            frame.set_offset(dx, dy);
            frame.fill_rect(0, 0, 320, 240, true);
            frame.seal_edges();
            assert!(
                frame.bytes().iter().all(|&b| b == 0xFF),
                "offset ({dx}, {dy}) left a seam"
            );
        }
    }

    #[test]
    fn shifted_render_has_no_edge_seam() {
        let mut dashboard = Dashboard::new();
        // 200 s ago -> shift index 1 -> offset (1, 0).
        dashboard.started = Instant::now() - Duration::from_secs(200);
        dashboard.push(&snapshot(Some(53.0), Some(44.0), 38.0), true);
        dashboard.invalidate();
        dashboard.render();
        // CPU half is white; the un-sealed left edge would be clear black.
        assert_eq!(dashboard.frame.bytes()[0], 0xFF);
        for y in 0..240 {
            let left = (y * 320) * 2;
            assert_eq!(
                dashboard.frame.bytes()[left],
                dashboard.frame.bytes()[left + 2],
                "left edge not sealed at row {y}"
            );
        }
        assert!(dashboard.frame.is_strict_1bit());
    }

    #[test]
    fn ram_text_centered_on_segment_bar() {
        let mut dashboard = Dashboard::new();
        if dashboard.text.engine.is_none() {
            return; // fallback bitmap font is only 7 px tall
        }
        dashboard.push(&snapshot(Some(53.0), Some(44.0), 38.0), true);
        dashboard.invalidate();
        dashboard.render();
        // Ink rows in the label/% region (x < 144) must center on the
        // segment bar (y 205..227, center 216).
        let mut min_y = 240i32;
        let mut max_y = 0i32;
        for y in 192..240 {
            for x in 0..144 {
                if dashboard.frame.bytes()[(y * 320 + x) * 2] != 0 {
                    min_y = min_y.min(y as i32);
                    max_y = max_y.max(y as i32);
                }
            }
        }
        assert!(min_y >= 205 && max_y <= 227, "text rows {min_y}..{max_y} not within bar 205..227");
        let center = (min_y + max_y) / 2;
        assert!((center - 216).abs() <= 1, "text center {center} != bar center 216");
    }

    #[test]
    fn zen_render_centers_temp_on_mockup() {
        let mut zen = ZenView::new();
        zen.push(&snapshot(Some(55.0), Some(44.0), 38.0), true);
        let bytes = zen.render().to_vec();
        // Header ink at rows 52..61 (lowered, closer to the reading)
        assert!(
            (52..68).any(|y| (0..320).any(|x| bytes[(y * 320 + x) * 2] != 0)),
            "zen header missing"
        );
        // Divider line at y 80, x 48..272 only
        assert!(
            (48..272).all(|x| bytes[(80 * 320 + x) * 2] != 0),
            "zen divider missing"
        );
        assert!(
            (0..48).all(|x| bytes[(80 * 320 + x) * 2] == 0)
                && (272..320).all(|x| bytes[(80 * 320 + x) * 2] == 0),
            "zen divider too wide"
        );
        // Temp ink (below divider at y 80) must center on the mockup cy 143
        let mut min_y = 240i32;
        let mut max_y = 0i32;
        for y in 81..200 {
            for x in 0..320 {
                if bytes[(y * 320 + x) * 2] != 0 {
                    min_y = min_y.min(y as i32);
                    max_y = max_y.max(y as i32);
                }
            }
        }
        let center = (min_y + max_y) / 2;
        assert!((center - 143).abs() <= 2, "zen temp center {center} != mockup 143");
        // Header and reading horizontally aligned: ink centers within 1 px.
        let mut h_min_x = 320i32;
        let mut h_max_x = -1i32;
        let mut t_min_x = 320i32;
        let mut t_max_x = -1i32;
        for x in 0..320usize {
            if (52..68).any(|y| bytes[(y * 320 + x) * 2] != 0) {
                h_min_x = h_min_x.min(x as i32);
                h_max_x = h_max_x.max(x as i32);
            }
            if (81..200).any(|y| bytes[(y * 320 + x) * 2] != 0) {
                t_min_x = t_min_x.min(x as i32);
                t_max_x = t_max_x.max(x as i32);
            }
        }
        let h_center = (h_min_x + h_max_x) / 2;
        let t_center = (t_min_x + t_max_x) / 2;
        assert!(
            (h_center - t_center).abs() <= 1,
            "zen header center {h_center} != temp center {t_center}"
        );
        // °C unit bottom-aligned: ink reaches the digits' bottom row 176 at the
        // right of the digits, and no unit ink at the digits' top rows.
        assert!(
            (170..177).any(|y| (195..240).any(|x| bytes[(y * 320 + x) * 2] != 0)),
            "zen unit not bottom-aligned"
        );
        assert!(
            (111..125).all(|y| (195..240).all(|x| bytes[(y * 320 + x) * 2] == 0)),
            "zen unit is top-aligned"
        );
    }

    #[test]
    fn zen_render_shows_placeholder_when_cpu_missing() {
        let mut zen = ZenView::new();
        zen.push(&snapshot(None, Some(44.0), 38.0), true);
        let bytes = zen.render().to_vec();
        assert!(
            (57..200).any(|y| (0..320).any(|x| bytes[(y * 320 + x) * 2] != 0)),
            "zen placeholder missing"
        );
    }

    #[test]
    fn load_text_shows_placeholder_when_unknown() {
        assert_eq!(load_text(None), "--%");
        assert_eq!(load_text(Some(42.4)), "42%");
    }

    #[test]
    fn graph_y_mapping_matches_mockup() {
        assert_eq!(temp_to_graph_y(30), 204);
        assert_eq!(temp_to_graph_y(100), 48);
        assert_eq!(temp_to_graph_y(65), 126);
        assert_eq!(temp_to_graph_y(40), 182);
        assert_eq!(temp_to_graph_y(60), 137);
        assert_eq!(temp_to_graph_y(80), 93);
        // Clamped outside the range.
        assert_eq!(temp_to_graph_y(10), 204);
        assert_eq!(temp_to_graph_y(120), 48);
    }

    #[test]
    fn graph_history_caps_at_twelve_and_samples_every_five_seconds() {
        let mut view = GraphView::new();
        view.push(&snapshot(Some(50.0), Some(44.0), 38.0), true);
        // Non-immediate push within 5 s must not append.
        view.push(&snapshot(Some(51.0), Some(45.0), 38.0), false);
        assert_eq!(view.history.len(), 1);
        // Immediate pushes append and cap at 12.
        for _ in 0..20 {
            view.push(&snapshot(Some(52.0), Some(46.0), 38.0), true);
        }
        assert_eq!(view.history.len(), 12);
    }

    #[test]
    fn graph_render_draws_traces_and_markers() {
        let mut view = GraphView::new();
        // 12 samples, 5 s apart: alternating temps so both traces move.
        for i in 0..12 {
            view.push(
                &snapshot(
                    Some(48.0 + (i % 3) as f32 * 6.0),
                    Some(44.0 + (i % 4) as f32 * 4.0),
                    38.0,
                ),
                true,
            );
        }
        let bytes = view.render().to_vec();
        // White panel: top-left corner is white.
        assert_eq!(bytes[0], 0xFF, "graph panel must be white");
        // Traces are black ink in the plot area.
        let black_in_plot = (48..204).any(|y| (48..304).any(|x| bytes[(y * 320 + x) * 2] == 0));
        assert!(black_in_plot, "graph traces missing");
        // Endpoint markers at x 301: CPU disc (white centre, black ring).
        let end_x = 301;
        let cpu_y = temp_to_graph_y(60);
        assert_eq!(
            bytes[((cpu_y * 320 + end_x) * 2) as usize],
            0xFF,
            "CPU endpoint disc centre must be white"
        );
        // Legend chips: CPU chip outline is black at (8, 8).
        assert_eq!(bytes[(8 * 320 + 8) * 2], 0, "CPU legend outline missing");
        // GPU chip is solid black.
        assert_eq!(bytes[(8 * 320 + 94) * 2], 0, "GPU legend chip missing");
    }
}
