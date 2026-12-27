//! Native 1-bit dashboard renderer with visual parity to the C# GDI+ design.
//!
//! Shapes are rasterized directly into the strict 0x0000/0xFFFF RGB565 frame.
//! Text uses Segoe UI Bold rasterized by GDI+ into cached 1-bit bitmaps (only
//! when a string changes). Geometry, thresholds, tweens, peaks, alerts, slosh,
//! and burn-in shift mirror `DashboardRenderer.cs`.

use crate::frame::Frame;
use crate::geometry::{
    distance_to_segment, fill_polygon, mask_fill, mask_stroke, rotate, thick_line, Mask, RectF,
};
use crate::sensors::Snapshot;
use crate::text::{CachedText, FontKind, TextEngine, TextSlot};
use std::time::{Duration, Instant};

const RENDER_PERIOD: Duration = Duration::from_millis(250);

const CPU_WARNING_AT: f32 = 75.0;
const CPU_CRITICAL_AT: f32 = 85.0;
const GPU_WARNING_AT: f32 = 78.0;
const GPU_CRITICAL_AT: f32 = 86.0;
const RAM_WARNING_AT: f32 = 75.0;
const RAM_CRITICAL_AT: f32 = 88.0;
const SLOSH_THRESHOLD: f32 = 5.0;
const SLOSH_SECONDS: f32 = 1.4;
const OLED_SHIFT_SECONDS: f64 = 180.0;
const SHIFT: [(i32, i32); 6] = [(0, 0), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];

const CPU_CARD: RectF = RectF::new(8.0, 8.0, 148.0, 132.0);
const CPU_CARD_INNER: RectF = RectF::new(10.0, 10.0, 144.0, 128.0);
const GPU_CARD: RectF = RectF::new(164.0, 8.0, 148.0, 132.0);
const GPU_CARD_INNER: RectF = RectF::new(166.0, 10.0, 144.0, 128.0);
const RAM_CARD: RectF = RectF::new(8.0, 148.0, 304.0, 84.0);
const RAM_CARD_INNER: RectF = RectF::new(10.0, 150.0, 300.0, 80.0);
const TANK: RectF = RectF::new(164.0, 158.0, 136.0, 64.0);
const TANK_INNER: RectF = RectF::new(165.0, 159.0, 134.0, 62.0);

const TANK_X: f32 = 164.0;
const TANK_Y: f32 = 158.0;
const TANK_HEIGHT: f32 = 64.0;
const TANK_INNER_Y: f32 = 159.0;
const TANK_INNER_WIDTH: f32 = 134.0;
const TANK_INNER_HEIGHT: f32 = 62.0;
const SLOSH_BLEED: f32 = 24.0;
const WAVE_POINTS: usize = 185;
const WAVE_PERIOD: f64 = 76.0;
const WAVE_HALF: f64 = 38.0;

const RING_CPU_X: i32 = 82;
const RING_GPU_X: i32 = 238;
const RING_Y: i32 = 74;
const RING_RADIUS: f32 = 52.0;
const RING_HALF_WIDTH: f32 = 5.0;
const RING_EXTENT: i32 = 59;
const RING_GRID: i32 = RING_EXTENT * 2 + 1;

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Normal,
    Warning,
    Critical,
}

fn level(value: f32, warning: f32, critical: f32) -> Level {
    if value >= critical {
        Level::Critical
    } else if value >= warning {
        Level::Warning
    } else {
        Level::Normal
    }
}

fn finite(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

struct CardMasks {
    fill: Mask,
    normal: Mask,
    warning: [Mask; 2],
    critical: Mask,
}

impl CardMasks {
    fn new(outer: RectF, inner: RectF) -> Self {
        Self {
            fill: mask_fill(outer, 16.0),
            normal: mask_stroke(outer, 16.0, 1.0),
            warning: [mask_stroke(outer, 16.0, 1.0), mask_stroke(inner, 14.0, 1.0)],
            critical: mask_stroke(outer, 16.0, 3.0),
        }
    }
}

struct RingLayer {
    track: Vec<u64>,
    arc_pixels: Vec<ArcPixel>,
}

/// A pixel that can reach the 8/16 sample threshold for the arc. `min_q` and
/// `max_q` bound the sweep thresholds (tenths of a degree) of its annulus
/// samples, so most frames decide the pixel without re-sampling.
struct ArcPixel {
    px: i16,
    py: i16,
    min_q: i16,
    max_q: i16,
}

impl RingLayer {
    fn new(cx: i32, cy: i32) -> Self {
        let inner = RING_RADIUS - RING_HALF_WIDTH;
        let outer = RING_RADIUS + RING_HALF_WIDTH;
        let grid = (RING_GRID * RING_GRID) as usize;
        let mut track = vec![0u64; grid.div_ceil(64)];
        let mut arc_pixels = Vec::new();
        let cxf = cx as f32;
        let cyf = cy as f32;
        for ly in 0..RING_GRID {
            for lx in 0..RING_GRID {
                let px = cx - RING_EXTENT + lx;
                let py = cy - RING_EXTENT + ly;
                let dx = px as f32 + 0.5 - cxf;
                let dy = py as f32 + 0.5 - cyf;
                let r = (dx * dx + dy * dy).sqrt();
                if r < inner - 1.0 || r > outer + 1.0 {
                    continue;
                }
                if (inner..=outer).contains(&r) && (px + py) & 1 == 0 {
                    let index = (ly * RING_GRID + lx) as usize;
                    track[index / 64] |= 1u64 << (index % 64);
                }
                let mut count = 0;
                let mut min_angle = f32::INFINITY;
                let mut max_angle = f32::NEG_INFINITY;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let sdx = px as f32 + (sx as f32 + 0.5) * 0.25 - cxf;
                        let sdy = py as f32 + (sy as f32 + 0.5) * 0.25 - cyf;
                        let sr = (sdx * sdx + sdy * sdy).sqrt();
                        if (inner..=outer).contains(&sr) {
                            count += 1;
                            let mut angle = sdy.atan2(sdx).to_degrees() + 90.0;
                            if angle < 0.0 {
                                angle += 360.0;
                            }
                            min_angle = min_angle.min(angle);
                            max_angle = max_angle.max(angle);
                        }
                    }
                }
                if count >= 8 && (inner..=outer).contains(&r) {
                    arc_pixels.push(ArcPixel {
                        px: px as i16,
                        py: py as i16,
                        min_q: (min_angle * 10.0).floor() as i16,
                        max_q: (max_angle * 10.0).ceil() as i16,
                    });
                }
            }
        }
        Self { track, arc_pixels }
    }
}

fn arc_pixel_hits(px: i32, py: i32, cx: i32, cy: i32, sweep: f32) -> bool {
    let inner = RING_RADIUS - RING_HALF_WIDTH;
    let outer = RING_RADIUS + RING_HALF_WIDTH;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let mut hits = 0;
    for sy in 0..4 {
        for sx in 0..4 {
            let sdx = px as f32 + (sx as f32 + 0.5) * 0.25 - cxf;
            let sdy = py as f32 + (sy as f32 + 0.5) * 0.25 - cyf;
            let sr = (sdx * sdx + sdy * sdy).sqrt();
            if (inner..=outer).contains(&sr) {
                let mut angle = sdy.atan2(sdx).to_degrees() + 90.0;
                if angle < 0.0 {
                    angle += 360.0;
                }
                if angle <= sweep {
                    hits += 1;
                }
            }
        }
    }
    hits >= 8
}

struct TextLayer {
    engine: Option<TextEngine>,
    labels: [Option<CachedText>; 3],
    unit_widths: [f32; 2],
    values: [TextSlot; 2],
    ring_units: [TextSlot; 2],
    ram_pct: TextSlot,
    ram_unit: TextSlot,
    ram_used: TextSlot,
}

impl TextLayer {
    fn new() -> Self {
        let mut engine = TextEngine::new();
        let mut labels = [None, None, None];
        let mut unit_widths = [0.0, 0.0];
        if let Some(engine) = engine.as_mut() {
            let cpu_width = engine.measure_tracked("CPU", 1.2);
            labels[0] = Some(engine.render_tracked_at(
                "CPU",
                1.2,
                RING_CPU_X as f32 - cpu_width / 2.0,
                46.0,
            ));
            let gpu_width = engine.measure_tracked("GPU", 1.2);
            labels[1] = Some(engine.render_tracked_at(
                "GPU",
                1.2,
                RING_GPU_X as f32 - gpu_width / 2.0,
                46.0,
            ));
            labels[2] = Some(engine.render_tracked_at("RAM", 1.2, 24.0, 153.0));
            unit_widths[0] = engine.measure(FontKind::Unit, "°C");
            unit_widths[1] = engine.measure(FontKind::WideUnit, "°C");
        }
        Self {
            engine,
            labels,
            unit_widths,
            values: std::array::from_fn(|_| TextSlot::new()),
            ring_units: std::array::from_fn(|_| TextSlot::new()),
            ram_pct: TextSlot::new(),
            ram_unit: TextSlot::new(),
            ram_used: TextSlot::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ring(
        &mut self,
        frame: &mut Frame,
        which: usize,
        value: &str,
        wide: bool,
        missing: bool,
        ink: bool,
    ) {
        let cx = if which == 0 { RING_CPU_X } else { RING_GPU_X };
        let Some(engine) = self.engine.as_mut() else {
            let label = if which == 0 { "CPU" } else { "GPU" };
            frame.centered_text(cx, 42, label, 2, ink);
            if missing {
                frame.centered_text(cx, 62, "--", 4, ink);
            } else {
                frame.centered_text(cx, 65, &format!("{value}°C"), 3, ink);
            }
            return;
        };

        if let Some(label) = self.labels[which].as_ref() {
            label.blit(frame, ink);
        }

        if missing {
            let width = self.values[which].width(engine, FontKind::Value, value);
            let x = cx as f32 - width / 2.0;
            self.values[which].set(engine, FontKind::Value, value, x, 56.0);
            if let Some(cache) = self.values[which].cache() {
                cache.blit(frame, ink);
            }
            return;
        }

        let font = if wide {
            FontKind::WideValue
        } else {
            FontKind::Value
        };
        let value_width = self.values[which].width(engine, font, value);
        let unit_index = usize::from(wide);
        let total = value_width + 1.0 + self.unit_widths[unit_index];
        let x = cx as f32 - total / 2.0;
        let value_y = if wide { 61.0 } else { 56.0 };
        self.values[which].set(engine, font, value, x, value_y);
        if let Some(cache) = self.values[which].cache() {
            cache.blit(frame, ink);
        }

        let unit_font = if wide {
            FontKind::WideUnit
        } else {
            FontKind::Unit
        };
        let unit_x = x + value_width + 1.0;
        let unit_y = value_y + if wide { 8.0 } else { 11.0 };
        self.ring_units[unit_index].set(engine, unit_font, "°C", unit_x, unit_y);
        if let Some(cache) = self.ring_units[unit_index].cache() {
            cache.blit(frame, ink);
        }
    }

    fn draw_ram(&mut self, frame: &mut Frame, pct: &str, used: &str, ink: bool) {
        let Some(engine) = self.engine.as_mut() else {
            frame.text(24, 158, "RAM", 2, ink);
            frame.text(24, 176, &format!("{pct}%"), 4, ink);
            frame.text(24, 216, used, 1, ink);
            return;
        };

        if let Some(label) = self.labels[2].as_ref() {
            label.blit(frame, ink);
        }
        let pct_width = self.ram_pct.width(engine, FontKind::RamValue, pct);
        self.ram_pct.set(engine, FontKind::RamValue, pct, 24.0, 163.0);
        if let Some(cache) = self.ram_pct.cache() {
            cache.blit(frame, ink);
        }
        self.ram_unit.set(
            engine,
            FontKind::RamUnit,
            "%",
            24.0 + pct_width + 2.0,
            185.0,
        );
        if let Some(cache) = self.ram_unit.cache() {
            cache.blit(frame, ink);
        }
        self.ram_used.set(engine, FontKind::Used, used, 24.0, 212.0);
        if let Some(cache) = self.ram_used.cache() {
            cache.blit(frame, ink);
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
        u = (u - (x - t) / dx).clamp(0.0, 1.0);
    }
    let w = 1.0 - u;
    3.0 * w * w * u + 3.0 * w * u * u + u * u * u
}

pub struct Dashboard {
    frame: Frame,
    text: TextLayer,
    cards: [CardMasks; 3],
    rings: [RingLayer; 2],
    tank_border: Mask,
    tank_clip: Mask,
    started: Instant,
    next_render: Option<Instant>,
    cpu_text: Tween,
    gpu_text: Tween,
    ram_text: Tween,
    ram_used: Tween,
    cpu_arc: Tween,
    gpu_arc: Tween,
    ram_fill: Tween,
    cpu_target: f32,
    gpu_target: f32,
    ram_target: f32,
    cpu_missing: bool,
    gpu_missing: bool,
    cpu_peak: Option<f32>,
    gpu_peak: Option<f32>,
    last_ram: Option<f32>,
    ram_total: f32,
    slosh_start: Option<Instant>,
    slosh_direction: i32,
    used_tenths: i32,
    total_tenths: i32,
    ram_used_text: String,
    renders: u64,
    total_render_time: Duration,
    max_render_time: Duration,
}

impl Dashboard {
    pub fn new() -> Self {
        Self {
            frame: Frame::new(),
            text: TextLayer::new(),
            cards: [
                CardMasks::new(CPU_CARD, CPU_CARD_INNER),
                CardMasks::new(GPU_CARD, GPU_CARD_INNER),
                CardMasks::new(RAM_CARD, RAM_CARD_INNER),
            ],
            rings: [
                RingLayer::new(RING_CPU_X, RING_Y),
                RingLayer::new(RING_GPU_X, RING_Y),
            ],
            tank_border: mask_stroke(TANK, 12.0, 1.0),
            tank_clip: mask_fill(TANK_INNER, 11.0),
            started: Instant::now(),
            next_render: None,
            cpu_text: Tween::new(),
            gpu_text: Tween::new(),
            ram_text: Tween::new(),
            ram_used: Tween::new(),
            cpu_arc: Tween::new(),
            gpu_arc: Tween::new(),
            ram_fill: Tween::new(),
            cpu_target: 0.0,
            gpu_target: 0.0,
            ram_target: 0.0,
            cpu_missing: true,
            gpu_missing: true,
            cpu_peak: None,
            gpu_peak: None,
            last_ram: None,
            ram_total: 16.0,
            slosh_start: None,
            slosh_direction: 0,
            used_tenths: -1,
            total_tenths: -1,
            ram_used_text: String::new(),
            renders: 0,
            total_render_time: Duration::ZERO,
            max_render_time: Duration::ZERO,
        }
    }

    /// Sets new sensor targets. Existing values ease toward them unless immediate is true.
    pub fn push(&mut self, snapshot: &Snapshot, immediate: bool) {
        let now = Instant::now();
        let cpu_opt = snapshot.cpu_c.filter(|value| value.is_finite());
        let gpu_opt = snapshot.gpu_c.filter(|value| value.is_finite());
        let cpu = finite(cpu_opt.unwrap_or(0.0));
        let gpu = finite(gpu_opt.unwrap_or(0.0));
        let ram = finite(snapshot.ram_pct).clamp(0.0, 100.0);
        let mut total = finite(snapshot.ram_total_gb);
        if total <= 0.0 {
            total = 16.0;
        }
        let used = finite(snapshot.ram_used_gb).clamp(0.0, total);

        self.cpu_target = cpu;
        self.gpu_target = gpu;
        self.ram_target = ram;
        self.ram_total = total;
        self.cpu_missing = cpu_opt.is_none();
        self.gpu_missing = gpu_opt.is_none();

        if immediate {
            self.cpu_text.set(cpu);
            self.gpu_text.set(gpu);
            self.ram_text.set(ram);
            self.ram_used.set(used);
            self.cpu_arc.set(cpu);
            self.gpu_arc.set(gpu);
            self.ram_fill.set(ram);
            self.last_ram = Some(ram);
            self.slosh_direction = 0;
        } else {
            self.cpu_text.push(cpu, now, 1.0, false);
            self.gpu_text.push(gpu, now, 1.0, false);
            self.ram_text.push(ram, now, 1.0, false);
            self.ram_used.push(used, now, 1.0, false);
            self.cpu_arc.push(cpu, now, 1.1, true);
            self.gpu_arc.push(gpu, now, 1.1, true);
            self.ram_fill.push(ram, now, 1.4, true);
            if let Some(last) = self.last_ram {
                if (ram - last).abs() >= SLOSH_THRESHOLD {
                    self.slosh_direction = if ram > last { 1 } else { -1 };
                    self.slosh_start = Some(now);
                }
            }
            self.last_ram = Some(ram);
        }

        if let Some(value) = cpu_opt {
            let value = finite(value);
            self.cpu_peak = Some(self.cpu_peak.map_or(value, |peak| peak.max(value)));
        }
        if let Some(value) = gpu_opt {
            let value = finite(value);
            self.gpu_peak = Some(self.gpu_peak.map_or(value, |peak| peak.max(value)));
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

        let cpu_text = self.cpu_text.value(now);
        let gpu_text = self.gpu_text.value(now);
        let ram_text = self.ram_text.value(now);
        let ram_used = self.ram_used.value(now);
        let cpu_arc = self.cpu_arc.value(now);
        let gpu_arc = self.gpu_arc.value(now);
        let ram_fill = self.ram_fill.value(now);

        let cpu_level = level(self.cpu_target, CPU_WARNING_AT, CPU_CRITICAL_AT);
        let gpu_level = level(self.gpu_target, GPU_WARNING_AT, GPU_CRITICAL_AT);
        let ram_level = level(self.ram_target, RAM_WARNING_AT, RAM_CRITICAL_AT);

        self.draw_ring_card(0, cpu_level, cpu_arc, cpu_text);
        self.draw_ring_card(1, gpu_level, gpu_arc, gpu_text);

        let (rotation, chop) = self.slosh(now);
        self.draw_ram_card(ram_level, ram_fill, ram_text, ram_used, seconds, rotation, chop);
    }

    fn draw_ring_card(&mut self, which: usize, alert: Level, arc_value: f32, text_value: f32) {
        let inverted = alert == Level::Critical;
        let paper = inverted;
        let ink = !inverted;
        draw_card(&mut self.frame, &self.cards[which], alert);

        let (cx, target, missing, peak) = if which == 0 {
            (RING_CPU_X, self.cpu_target, self.cpu_missing, self.cpu_peak)
        } else {
            (RING_GPU_X, self.gpu_target, self.gpu_missing, self.gpu_peak)
        };
        let percent = ((arc_value - 20.0) / 80.0).clamp(0.0, 1.0);
        draw_ring(
            &mut self.frame,
            &self.rings[which],
            cx,
            RING_Y,
            percent,
            peak,
            ink,
            paper,
        );

        let wide = target >= 100.0 && !missing;
        let value_text = if missing {
            "--".to_owned()
        } else {
            format!("{}", text_value.round() as i32)
        };
        self.text
            .draw_ring(&mut self.frame, which, &value_text, wide, missing, ink);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ram_card(
        &mut self,
        alert: Level,
        fill_value: f32,
        text_value: f32,
        used_value: f32,
        seconds: f64,
        rotation: f32,
        chop: f32,
    ) {
        let inverted = alert == Level::Critical;
        let ink = !inverted;
        draw_card(&mut self.frame, &self.cards[2], alert);

        let pct_text = format!("{}", text_value.round() as i32);
        let used_tenths = (used_value * 10.0).round() as i32;
        let total_tenths = (self.ram_total * 10.0).round() as i32;
        if used_tenths != self.used_tenths || total_tenths != self.total_tenths {
            self.used_tenths = used_tenths;
            self.total_tenths = total_tenths;
            self.ram_used_text = format_used(used_tenths, total_tenths);
        }
        self.text
            .draw_ram(&mut self.frame, &pct_text, &self.ram_used_text, ink);

        draw_tank(
            &mut self.frame,
            fill_value,
            alert,
            seconds,
            rotation,
            chop,
            &self.tank_border,
            &self.tank_clip,
            ink,
        );
    }

    fn slosh(&mut self, now: Instant) -> (f32, f32) {
        if self.slosh_direction == 0 {
            return (0.0, 1.0);
        }
        let Some(start) = self.slosh_start else {
            return (0.0, 1.0);
        };
        let elapsed = now.saturating_duration_since(start).as_secs_f32();
        if elapsed < SLOSH_SECONDS {
            let rp = (elapsed / SLOSH_SECONDS * 14.0).floor() / 14.0;
            let cp = (elapsed / SLOSH_SECONDS * 10.0).floor() / 10.0;
            (
                slosh_angle(rp) * self.slosh_direction as f32,
                slosh_chop(cp),
            )
        } else {
            self.slosh_direction = 0;
            (0.0, 1.0)
        }
    }
}

fn draw_card(frame: &mut Frame, masks: &CardMasks, alert: Level) {
    let inverted = alert == Level::Critical;
    if inverted {
        masks.fill.blit(frame, true);
    }
    let ink = !inverted;
    match alert {
        Level::Normal => masks.normal.blit(frame, ink),
        Level::Warning => {
            for mask in &masks.warning {
                mask.blit(frame, ink);
            }
        }
        Level::Critical => masks.critical.blit(frame, ink),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_ring(
    frame: &mut Frame,
    layer: &RingLayer,
    cx: i32,
    cy: i32,
    percent: f32,
    peak: Option<f32>,
    ink: bool,
    paper: bool,
) {
    let cxf = cx as f32;
    let cyf = cy as f32;
    let sweep = percent * 360.0;

    for (word_index, &word) in layer.track.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let bit = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let index = word_index * 64 + bit;
            if index >= (RING_GRID * RING_GRID) as usize {
                break;
            }
            let lx = (index as i32) % RING_GRID;
            let ly = (index as i32) / RING_GRID;
            frame.pixel(cx - RING_EXTENT + lx, cy - RING_EXTENT + ly, ink);
        }
    }

    if percent > 0.0 {
        let sweep_q = (sweep * 10.0).floor() as i32;
        for pixel in &layer.arc_pixels {
            let in_arc = if sweep_q >= pixel.max_q as i32 {
                true
            } else if sweep_q < pixel.min_q as i32 {
                false
            } else {
                arc_pixel_hits(pixel.px as i32, pixel.py as i32, cx, cy, sweep)
            };
            if in_arc {
                frame.pixel(pixel.px as i32, pixel.py as i32, ink);
            }
        }
    }

    if let Some(peak) = peak {
        let peak_pct = ((peak - 20.0) / 80.0).clamp(0.0, 1.0);
        let angle = (-90.0 + peak_pct * 360.0).to_radians();
        let (sin, cos) = angle.sin_cos();
        let x0 = cxf + cos * (RING_RADIUS + RING_HALF_WIDTH + 1.0);
        let y0 = cyf + sin * (RING_RADIUS + RING_HALF_WIDTH + 1.0);
        let x1 = cxf + cos * (RING_RADIUS - RING_HALF_WIDTH - 1.0);
        let y1 = cyf + sin * (RING_RADIUS - RING_HALF_WIDTH - 1.0);
        let min_x = (x0.min(x1) - 2.0).floor() as i32;
        let max_x = (x0.max(x1) + 2.0).ceil() as i32;
        let min_y = (y0.min(y1) - 2.0).floor() as i32;
        let max_y = (y0.max(y1) + 2.0).ceil() as i32;
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                if distance_to_segment(px as f32 + 0.5, py as f32 + 0.5, x0, y0, x1, y1) <= 1.0 {
                    frame.pixel(px, py, ink);
                }
            }
        }
    }

    let angle = (-90.0 + percent * 360.0).to_radians();
    let (sin, cos) = angle.sin_cos();
    let dot_x = cxf + cos * RING_RADIUS;
    let dot_y = cyf + sin * RING_RADIUS;
    let min_x = (dot_x - 8.0).floor() as i32;
    let max_x = (dot_x + 8.0).ceil() as i32;
    let min_y = (dot_y - 8.0).floor() as i32;
    let max_y = (dot_y + 8.0).ceil() as i32;
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let dx = px as f32 + 0.5 - dot_x;
            let dy = py as f32 + 0.5 - dot_y;
            let d2 = dx * dx + dy * dy;
            if d2 <= 6.5 * 6.5 {
                frame.pixel(px, py, paper);
            }
            if d2 <= 4.5 * 4.5 {
                frame.pixel(px, py, ink);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tank(
    frame: &mut Frame,
    fill_value: f32,
    alert: Level,
    seconds: f64,
    rotation: f32,
    chop: f32,
    border: &Mask,
    clip: &Mask,
    ink: bool,
) {
    let fill = fill_value.clamp(8.0, 92.0);
    let offset = (TANK_INNER_HEIGHT * (100.0 - fill) / 100.0 + 0.5).floor();
    let water_top = TANK_INNER_Y + offset;

    let (front_duration, back_duration) = match alert {
        Level::Critical => (1.8, 2.8),
        Level::Warning => (3.5, 5.5),
        Level::Normal => (6.0, 9.0),
    };
    let front_step =
        ((seconds * WAVE_PERIOD / front_duration).floor() as i64).rem_euclid(76) as i32;
    let back_step = ((seconds * WAVE_PERIOD / back_duration).floor() as i64).rem_euclid(76) as i32;
    let front_phase = (front_step * 4) % 76;
    let back_phase = (76 - (back_step * 4) % 76) % 76;

    let angle = rotation.to_radians();
    let (sin, cos) = angle.sin_cos();
    let pivot_x = 165.0 + TANK_INNER_WIDTH / 2.0;
    let pivot_y = water_top;
    let x_start = TANK_X - SLOSH_BLEED;

    let mut back: Vec<(f32, f32)> = Vec::with_capacity(WAVE_POINTS);
    let mut front: Vec<(f32, f32)> = Vec::with_capacity(WAVE_POINTS + 2);
    for i in 0..WAVE_POINTS {
        let x = x_start + i as f32;
        let front_local = wave_y(x as f64 + front_phase as f64) as f32;
        let front_y = water_top + 2.0 + chop * (front_local - 14.0);
        front.push(rotate(x, front_y, pivot_x, pivot_y, cos, sin));

        let back_local = wave_y(x as f64 + back_phase as f64) as f32;
        let back_y = water_top - 5.0 + chop * (back_local - 14.0);
        back.push(rotate(x, back_y, pivot_x, pivot_y, cos, sin));
    }
    let bottom_y = TANK_Y + TANK_HEIGHT + 40.0;
    front.push(rotate(
        x_start + (WAVE_POINTS - 1) as f32,
        bottom_y,
        pivot_x,
        pivot_y,
        cos,
        sin,
    ));
    front.push(rotate(x_start, bottom_y, pivot_x, pivot_y, cos, sin));

    for pair in back.windows(2) {
        thick_line(frame, pair[0], pair[1], 1.0, Some(clip), ink);
    }
    fill_polygon(frame, &front, Some(clip), ink);
    border.blit(frame, ink);
}

/// Quadratic wave path from the HTML SVG: period 76 px, center 7, crest 3, trough 11.
fn wave_y(x: f64) -> f64 {
    let u = x.rem_euclid(WAVE_PERIOD);
    if u < WAVE_HALF {
        let t = u / WAVE_HALF;
        7.0 - 16.0 * t * (1.0 - t)
    } else {
        let v = (u - WAVE_HALF) / WAVE_HALF;
        7.0 + 16.0 * v * (1.0 - v)
    }
}

fn slosh_angle(p: f32) -> f32 {
    if p < 0.16 {
        lerp(0.0, 4.5, p / 0.16)
    } else if p < 0.38 {
        lerp(4.5, -3.0, (p - 0.16) / 0.22)
    } else if p < 0.60 {
        lerp(-3.0, 1.8, (p - 0.38) / 0.22)
    } else if p < 0.80 {
        lerp(1.8, -0.8, (p - 0.60) / 0.20)
    } else {
        lerp(-0.8, 0.0, (p - 0.80) / 0.20)
    }
}

fn slosh_chop(p: f32) -> f32 {
    if p < 0.20 {
        lerp(1.0, 1.55, p / 0.20)
    } else if p < 0.48 {
        lerp(1.55, 0.85, (p - 0.20) / 0.28)
    } else if p < 0.72 {
        lerp(0.85, 1.25, (p - 0.48) / 0.24)
    } else {
        lerp(1.25, 1.0, (p - 0.72) / 0.28)
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn format_used(used_tenths: i32, total_tenths: i32) -> String {
    let used = format!("{}.{}", used_tenths / 10, (used_tenths % 10).abs());
    let total = if total_tenths % 10 == 0 {
        format!("{}", total_tenths / 10)
    } else {
        format!("{}.{}", total_tenths / 10, (total_tenths % 10).abs())
    };
    format!("{used} / {total} GB")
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
    fn edge_states_stay_strict_1bit() {
        let mut dashboard = Dashboard::new();
        for ram in [0.0, 75.0, 88.0, 100.0] {
            let sample = snapshot(Some(150.0), Some(101.4), ram);
            dashboard.push(&sample, true);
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
    fn wave_matches_reference_extremes() {
        assert_eq!(wave_y(0.0), 7.0);
        assert_eq!(wave_y(19.0), 3.0);
        assert_eq!(wave_y(38.0), 7.0);
        assert_eq!(wave_y(57.0), 11.0);
        assert_eq!(wave_y(76.0), 7.0);
    }

    #[test]
    fn cpu_and_gpu_ring_readout_text_redraws_when_value_changes() {
        let mut layer = TextLayer::new();
        {
            let engine = layer.engine.as_mut().expect("GDI+ text engine");
            assert_eq!(
                engine.measure(FontKind::Value, "40").to_bits(),
                engine.measure(FontKind::Value, "41").to_bits(),
                "test values must have the same centered origin"
            );
        }
        let mut first = Frame::new();
        layer.draw_ring(&mut first, 0, "40", false, false, true);
        let mut second = Frame::new();
        layer.draw_ring(&mut second, 0, "41", false, false, true);
        assert_ne!(first.bytes(), second.bytes());

        let mut third = Frame::new();
        layer.draw_ring(&mut third, 1, "50", false, false, true);
        let mut fourth = Frame::new();
        layer.draw_ring(&mut fourth, 1, "51", false, false, true);
        assert_ne!(third.bytes(), fourth.bytes());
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
    fn format_used_matches_csharp() {
        assert_eq!(format_used(124, 320), "12.4 / 32 GB");
        assert_eq!(format_used(124, 319), "12.4 / 31.9 GB");
        assert_eq!(format_used(0, 160), "0.0 / 16 GB");
        assert_eq!(format_used(125, 320), "12.5 / 32 GB");
    }

    #[test]
    fn slosh_triggers_on_five_point_jump() {
        let mut dashboard = Dashboard::new();
        dashboard.push(&snapshot(Some(50.0), Some(50.0), 38.0), true);
        assert_eq!(dashboard.slosh_direction, 0);
        dashboard.push(&snapshot(Some(50.0), Some(50.0), 43.0), false);
        assert_eq!(dashboard.slosh_direction, 1);
        dashboard.push(&snapshot(Some(50.0), Some(50.0), 39.0), false);
        assert_eq!(dashboard.slosh_direction, 1);
        dashboard.push(&snapshot(Some(50.0), Some(50.0), 30.0), false);
        assert_eq!(dashboard.slosh_direction, -1);
    }

    #[test]
    fn rounded_masks_threshold_correctly() {
        let fill = mask_fill(RectF::new(0.0, 0.0, 10.0, 10.0), 2.0);
        assert!(!fill.get(0, 0));
        assert!(fill.get(5, 5));
        assert!(fill.get(1, 5));
        let stroke = mask_stroke(RectF::new(0.0, 0.0, 10.0, 10.0), 2.0, 1.0);
        assert!(stroke.get(5, 0));
        assert!(stroke.get(5, -1));
        assert!(stroke.get(5, 10));
        assert!(!stroke.get(5, 5));
    }
}
