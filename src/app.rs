//! Stream worker, shared tray controls, and a no-USB benchmark.

use crate::display::Display;
use crate::metrics;
use crate::renderer::{Dashboard, GraphView, ZenView};
use crate::sensors::Sensors;
use crate::splash::{Splash, SPLASH_HOLD};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SAMPLE_PERIOD: Duration = Duration::from_secs(1);
const FRAME_PERIOD: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub struct Control {
    settings_key: String,
    running: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    zen: Arc<AtomicBool>,
    graph: Arc<AtomicBool>,
    brightness: Arc<AtomicI32>,
    status: Arc<Mutex<String>>,
}

impl Control {
    /// Restores the persisted tray settings so the last view survives a reboot.
    pub fn new() -> Self {
        Self::from_settings(crate::settings::SETTINGS_KEY, crate::settings::load())
    }

    #[cfg(test)]
    fn with_settings_key(settings_key: &str) -> Self {
        let settings = crate::settings::load_from(settings_key);
        Self::from_settings(settings_key, settings)
    }

    fn from_settings(settings_key: &str, settings: crate::settings::Settings) -> Self {
        Self {
            settings_key: settings_key.to_owned(),
            running: Arc::new(AtomicBool::new(true)),
            // Pause is transient: always start resumed, whatever was saved.
            paused: Arc::new(AtomicBool::new(false)),
            zen: Arc::new(AtomicBool::new(settings.zen)),
            graph: Arc::new(AtomicBool::new(settings.graph)),
            brightness: Arc::new(AtomicI32::new(0)),
            status: Arc::new(Mutex::new("starting".to_owned())),
        }
    }

    fn persist(&self) {
        let settings = crate::settings::Settings {
            zen: self.zen(),
            graph: self.graph(),
        };
        if self.settings_key == crate::settings::SETTINGS_KEY {
            crate::settings::save(&settings);
        } else {
            let _ = crate::settings::save_to(&self.settings_key, &settings);
        }
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn toggle_pause(&self) {
        // Transient: not persisted, so a reboot always resumes the panel.
        self.paused.fetch_xor(true, Ordering::AcqRel);
    }

    pub fn zen(&self) -> bool {
        self.zen.load(Ordering::Acquire)
    }

    pub fn toggle_zen(&self) {
        self.zen.fetch_xor(true, Ordering::AcqRel);
        self.persist();
    }

    #[cfg(test)]
    pub fn set_zen(&self, enabled: bool) {
        self.zen.store(enabled, Ordering::Release);
    }

    pub fn graph(&self) -> bool {
        self.graph.load(Ordering::Acquire)
    }

    pub fn toggle_graph(&self) {
        self.graph.fetch_xor(true, Ordering::AcqRel);
        self.persist();
    }

    #[cfg(test)]
    pub fn set_graph(&self, enabled: bool) {
        self.graph.store(enabled, Ordering::Release);
    }

    pub fn brightness(&self, direction: i32) {
        self.brightness.store(direction, Ordering::Release);
    }

    /// Takes the pending one-shot brightness command, if any.
    pub(crate) fn take_brightness(&self) -> i32 {
        self.brightness.swap(0, Ordering::AcqRel)
    }

    pub fn exit(&self) {
        self.running.store(false, Ordering::Release);
    }

    pub fn set_status(&self, text: impl Into<String>) {
        if let Ok(mut status) = self.status.lock() {
            *status = text.into();
        }
    }

    pub fn status(&self) -> String {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_else(|_| "unknown".to_owned())
    }
}

/// Tracks the splash clock across pause/resume. Pausing clears the start
/// instant so the boot-hold splash always plays from the beginning when the
/// stream resumes, whether the pause landed mid-splash or after it.
#[derive(Clone, Copy, Debug)]
struct StreamClock {
    started: Option<Instant>,
}

impl StreamClock {
    fn new(usb_enabled: bool, now: Instant) -> Self {
        Self {
            started: if usb_enabled { None } else { Some(now) },
        }
    }

    fn pause(&mut self) {
        self.started = None;
    }

    /// Starts the splash clock on the first connected iteration.
    fn mark_started(&mut self, now: Instant) {
        if self.started.is_none() {
            self.started = Some(now);
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        self.started
            .map(|started| now.saturating_duration_since(started))
            .unwrap_or(Duration::ZERO)
    }
}

/// One-shot brightness command target, abstracted so dispatch can be tested
/// without opening a WinUSB device.
trait BrightnessTarget {
    fn brightness_up(&self) -> io::Result<()>;
    fn brightness_down(&self) -> io::Result<()>;
}

impl BrightnessTarget for Display {
    fn brightness_up(&self) -> io::Result<()> {
        Display::brightness_up(self)
    }

    fn brightness_down(&self) -> io::Result<()> {
        Display::brightness_down(self)
    }
}

/// Called once per active loop iteration, before the Zen/Graph/Dashboard
/// branch, so a brightness command is applied in every mode.
fn dispatch_brightness(control: &Control, target: &impl BrightnessTarget) {
    let direction = control.take_brightness();
    let result = match direction {
        1 => target.brightness_up(),
        -1 => target.brightness_down(),
        _ => return,
    };
    if let Err(error) = result {
        // Not connected is the normal paused/absent-panel case; real write
        // failures are worth a line in the install log.
        if error.kind() != io::ErrorKind::NotConnected {
            crate::logging::install(&format!("brightness command failed: {error}"));
        }
    }
}

/// Same ownership model as the C# app: one worker owns USB, renderer and sensors.
pub fn stream_loop(control: Control, usb_enabled: bool, cpu_enabled: bool, gpu_enabled: bool) {
    let mut sensors = Sensors::with_options(gpu_enabled, cpu_enabled, true);
    crate::logging::install(&format!("stream: {}", sensors.cpu_status()));
    crate::logging::install(&format!("stream: {}", sensors.gpu_status()));
    let mut snapshot = sensors.sample();
    let mut dashboard: Option<Dashboard> = None;
    let mut zen_view: Option<ZenView> = None;
    let mut graph_view: Option<GraphView> = None;
    let mut splash: Option<Splash> = Some(Splash::new());
    // The animated boot-hold splash starts on the first successful panel
    // connection (or immediately when USB is disabled for dev runs), and
    // restarts whenever the stream resumes after a pause.
    let mut clock = StreamClock::new(usb_enabled, Instant::now());
    let mut next_sample = Instant::now() + SAMPLE_PERIOD;
    let mut display = Display::new();
    let mut zen_applied = false;
    let mut graph_applied = false;

    while control.running() {
        if control.paused() {
            if display.is_connected() {
                display.disconnect();
            }
            clock.pause();
            control.set_status("paused");
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }

        if usb_enabled && display.connect().is_err() {
            control.set_status("LM360 not found");
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        clock.mark_started(Instant::now());

        dispatch_brightness(&control, &display);

        let zen = control.zen();
        if zen != zen_applied {
            zen_applied = zen;
            if zen {
                snapshot = sensors.sample();
                next_sample = Instant::now() + SAMPLE_PERIOD;
                dashboard = None;
                graph_view = None;
            } else {
                zen_view = None;
            }
        }
        // Graph view is only meaningful outside zen mode.
        let graph = control.graph() && !zen;
        if graph != graph_applied {
            graph_applied = graph;
            if graph {
                snapshot = sensors.sample();
                next_sample = Instant::now() + SAMPLE_PERIOD;
                dashboard = None;
            } else {
                graph_view = None;
            }
        }

        if zen {
            control.set_status("zen mode");
            if Instant::now() >= next_sample {
                snapshot = sensors.sample();
                next_sample = Instant::now() + SAMPLE_PERIOD;
            }
            let first = zen_view.is_none();
            let view = zen_view.get_or_insert_with(ZenView::new);
            view.push(&snapshot, first);
            let send_started = Instant::now();
            if usb_enabled && display.send_frame(view.render()).is_err() {
                display.disconnect();
                control.set_status("display write failed");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            display.wait_for_next_frame(send_started);
            continue;
        }

        if graph {
            control.set_status("graph view");
            if Instant::now() >= next_sample {
                snapshot = sensors.sample();
                next_sample = Instant::now() + SAMPLE_PERIOD;
            }
            let first = graph_view.is_none();
            let view = graph_view.get_or_insert_with(GraphView::new);
            view.push(&snapshot, first);
            let send_started = Instant::now();
            if usb_enabled && display.send_frame(view.render()).is_err() {
                display.disconnect();
                control.set_status("display write failed");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            display.wait_for_next_frame(send_started);
            continue;
        }

        let send_started = Instant::now();
        let elapsed = clock.elapsed(send_started);
        let in_splash = elapsed < SPLASH_HOLD;
        let frame = if in_splash {
            splash.get_or_insert_with(Splash::new).frame_for_elapsed(elapsed)
        } else {
            splash = None;
            let dash = dashboard.get_or_insert_with(|| {
                let mut dash = Dashboard::new();
                dash.push(&snapshot, true);
                dash
            });
            dash.render()
        };

        if usb_enabled && display.send_frame(frame).is_err() {
            display.disconnect();
            control.set_status("display write failed");
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        if usb_enabled {
            control.set_status("1-bit dashboard");
        } else {
            control.set_status("1-bit dashboard (USB disabled)");
        }

        // Sample after the frame is on the wire, inside the 100 ms slack.
        if send_started >= next_sample {
            snapshot = sensors.sample();
            if let Some(dash) = dashboard.as_mut() {
                dash.push(&snapshot, false);
            }
            next_sample = Instant::now() + SAMPLE_PERIOD;
        }

        display.wait_for_next_frame(send_started);
    }

    display.disconnect();
}

/// Measures the native render + RAM/GPU/CPU sensor loop without opening USB,
/// a tray, or installing drivers.
pub fn run_benchmark(seconds: u64, use_gpu: bool, use_cpu: bool) {
    let (memory_before, private_before) = metrics::memory_mib();
    let load_started = Instant::now();
    let mut sensors = Sensors::with_options(use_gpu, use_cpu, false);
    let load_elapsed = load_started.elapsed();
    let (memory_after, private_after) = metrics::memory_mib();
    println!("GPU provider:    {}", sensors.gpu_status());
    println!("CPU provider:    {}", sensors.cpu_status());
    println!(
        "provider load:   {:.2} ms, working set {memory_before:.2} -> {memory_after:.2} MiB ({:+.2}), private {private_before:.2} -> {private_after:.2} MiB ({:+.2})",
        load_elapsed.as_secs_f64() * 1000.0,
        memory_after - memory_before,
        private_after - private_before
    );
    println!("Benchmark: {seconds}s, renderer + RAM/GPU/CPU sensors, USB disabled\n");

    let mut dashboard = Dashboard::new();
    let mut snapshot = sensors.sample();
    dashboard.push(&snapshot, true);
    let started = Instant::now();
    let cpu_started = metrics::cpu_time();
    let mut phase: Option<Instant> = None;
    let mut next_sample = Instant::now();
    let mut sends = 0u64;
    let mut sample_count = 0u64;
    let mut sample_time = Duration::ZERO;
    let mut max_sample = Duration::ZERO;
    let mut gaps = Vec::with_capacity(seconds as usize * 10 + 2);
    let mut previous_send: Option<Instant> = None;

    while started.elapsed() < Duration::from_secs(seconds) {
        let send_started = Instant::now();
        if let Some(previous) = previous_send {
            gaps.push(send_started.duration_since(previous));
        }
        previous_send = Some(send_started);

        std::hint::black_box(dashboard.render());
        sends += 1;

        if send_started >= next_sample {
            let sample_started = Instant::now();
            snapshot = sensors.sample();
            dashboard.push(&snapshot, false);
            let elapsed = sample_started.elapsed();
            sample_count += 1;
            sample_time += elapsed;
            max_sample = max_sample.max(elapsed);
            next_sample = Instant::now() + SAMPLE_PERIOD;
        }

        let earliest = phase
            .map(|value| value + FRAME_PERIOD)
            .unwrap_or(send_started);
        if earliest > send_started {
            let now = Instant::now();
            if earliest > now + Duration::from_millis(1) {
                std::thread::sleep(earliest - now - Duration::from_millis(1));
            }
        }
        phase = Some(earliest.max(send_started));
    }

    let elapsed = started.elapsed();
    let cpu = metrics::cpu_time().saturating_sub(cpu_started);
    let (renders, total_render, max_render) = dashboard.stats();
    gaps.sort_unstable();
    let average_gap = if gaps.is_empty() {
        Duration::ZERO
    } else {
        gaps.iter().sum::<Duration>() / gaps.len() as u32
    };
    let p95 = gaps
        .get((gaps.len().saturating_sub(1)) * 95 / 100)
        .copied()
        .unwrap_or_default();
    let max_gap = gaps.last().copied().unwrap_or_default();
    let (working_set, private) = metrics::memory_mib();

    println!("duration:           {:.2}s", elapsed.as_secs_f64());
    println!(
        "simulated sends:    {sends} ({:.2}/s)",
        sends as f64 / elapsed.as_secs_f64()
    );
    println!(
        "renders:            {renders} ({:.2}/s)",
        renders as f64 / elapsed.as_secs_f64()
    );
    println!(
        "render cost:        avg {:.3} ms, max {:.3} ms",
        (total_render.as_secs_f64() * 1000.0) / renders.max(1) as f64,
        max_render.as_secs_f64() * 1000.0
    );
    println!(
        "loop gaps:          avg {:.1} ms, p95 {:.1} ms, max {:.1} ms",
        average_gap.as_secs_f64() * 1000.0,
        p95.as_secs_f64() * 1000.0,
        max_gap.as_secs_f64() * 1000.0
    );
    println!(
        "sensor samples:     {sample_count}, avg {:.3} ms, max {:.3} ms",
        sample_time.as_secs_f64() * 1000.0 / sample_count.max(1) as f64,
        max_sample.as_secs_f64() * 1000.0
    );
    println!(
        "instrumented work:  {:.4}% of one core (render + sensor calls)",
        (total_render + sample_time).as_secs_f64() / elapsed.as_secs_f64() * 100.0
    );
    println!(
        "OS-accounted CPU:   {:.4}% of one core (coarse 15.6 ms accounting)",
        cpu.as_secs_f64() / elapsed.as_secs_f64() * 100.0
    );
    println!("working set:        {working_set:.2} MiB");
    println!("private memory:     {private:.2} MiB");
    println!(
        "last sample:        CPU {:?} ({:?}%), GPU {:?} ({:?}%), RAM {:.1}% ({:.1}/{:.1} GB)",
        snapshot.cpu_c,
        snapshot.cpu_load,
        snapshot.gpu_c,
        snapshot.gpu_load,
        snapshot.ram_pct,
        snapshot.ram_used_gb,
        snapshot.ram_total_gb
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{load_from, remove_from, save_to, Settings, TestKey};

    #[test]
    fn control_zen_toggles_independently_of_pause() {
        let key = TestKey::new("control-zen-toggle");
        let control = Control::with_settings_key(key.path());
        assert!(!control.zen());
        control.toggle_zen();
        assert!(control.zen());
        control.toggle_pause();
        assert!(control.paused());
        assert!(control.zen());
        assert_eq!(
            load_from(key.path()),
            Settings {
                zen: true,
                graph: false,
            }
        );
        control.set_zen(false);
        assert!(!control.zen());
        control.exit();
        assert!(!control.running());
    }

    #[test]
    fn control_graph_toggles_independently_of_zen_and_pause() {
        let key = TestKey::new("control-graph-toggle");
        let control = Control::with_settings_key(key.path());
        assert!(!control.graph());
        control.toggle_graph();
        assert!(control.graph());
        control.toggle_zen();
        assert!(control.zen());
        assert!(control.graph());
        assert_eq!(
            load_from(key.path()),
            Settings {
                zen: true,
                graph: true,
            }
        );
        control.set_graph(false);
        assert!(!control.graph());
        assert!(control.zen());
    }

    #[derive(Default)]
    struct FakeBrightness {
        calls: std::cell::RefCell<Vec<&'static str>>,
        error: Option<io::ErrorKind>,
    }

    impl FakeBrightness {
        fn record(&self, call: &'static str) -> io::Result<()> {
            self.calls.borrow_mut().push(call);
            match self.error {
                Some(kind) => Err(io::Error::new(kind, "fake failure")),
                None => Ok(()),
            }
        }
    }

    impl BrightnessTarget for FakeBrightness {
        fn brightness_up(&self) -> io::Result<()> {
            self.record("up")
        }

        fn brightness_down(&self) -> io::Result<()> {
            self.record("down")
        }
    }

    #[test]
    fn brightness_is_dispatched_before_mode_branches() {
        let key = TestKey::new("brightness-mode-dispatch");
        let control = Control::with_settings_key(key.path());
        let target = FakeBrightness::default();

        // Zen mode still consumes brightness commands.
        control.set_zen(true);
        assert!(control.zen());
        control.brightness(1);
        dispatch_brightness(&control, &target);
        assert_eq!(*target.calls.borrow(), vec!["up"]);
        assert_eq!(control.take_brightness(), 0, "command must be consumed once");

        // Graph mode likewise.
        control.set_zen(false);
        control.set_graph(true);
        assert!(control.graph());
        control.brightness(-1);
        dispatch_brightness(&control, &target);
        assert_eq!(*target.calls.borrow(), vec!["up", "down"]);

        // Dashboard mode and an unknown direction behave the same way.
        control.set_graph(false);
        control.brightness(99);
        dispatch_brightness(&control, &target);
        assert_eq!(*target.calls.borrow(), vec!["up", "down"]);
        control.brightness(1);
        dispatch_brightness(&control, &target);
        assert_eq!(*target.calls.borrow(), vec!["up", "down", "up"]);
    }

    #[test]
    fn brightness_dispatch_is_silent_when_panel_is_not_connected() {
        let key = TestKey::new("brightness-not-connected");
        let control = Control::with_settings_key(key.path());
        let target = FakeBrightness {
            calls: std::cell::RefCell::new(Vec::new()),
            error: Some(io::ErrorKind::NotConnected),
        };
        control.brightness(1);
        dispatch_brightness(&control, &target);
        assert_eq!(*target.calls.borrow(), vec!["up"]);
        assert_eq!(control.take_brightness(), 0);
    }

    #[test]
    fn stream_clock_restarts_splash_after_pause() {
        let now = Instant::now();
        let mut clock = StreamClock::new(true, now);
        // Before the first connection the splash clock has not started.
        assert_eq!(clock.elapsed(now + Duration::from_secs(5)), Duration::ZERO);
        clock.mark_started(now);
        assert_eq!(clock.elapsed(now + Duration::from_secs(1)), Duration::from_secs(1));
        // Pausing mid-splash or after it clears the start; resuming begins a
        // fresh boot-hold window instead of skipping the splash.
        clock.pause();
        let resumed = now + Duration::from_secs(30);
        assert_eq!(clock.elapsed(resumed), Duration::ZERO);
        clock.mark_started(resumed);
        let elapsed = clock.elapsed(resumed + Duration::from_millis(400));
        assert!(elapsed < SPLASH_HOLD, "splash skipped after resume: {elapsed:?}");
        assert_eq!(elapsed, Duration::from_millis(400));

        // USB-disabled dev runs start the clock immediately, and a pause
        // still resets it.
        let mut dev = StreamClock::new(false, now);
        assert_eq!(dev.elapsed(now + Duration::from_secs(2)), Duration::from_secs(2));
        dev.pause();
        assert_eq!(dev.elapsed(now + Duration::from_secs(2)), Duration::ZERO);
    }

    #[test]
    fn control_new_restores_persisted_settings() {
        let key = TestKey::new("control-new-restores-settings");
        assert!(save_to(
            key.path(),
            &Settings {
                zen: true,
                graph: true,
            }
        ));
        let control = Control::with_settings_key(key.path());
        assert!(control.zen());
        assert!(control.graph());
        // Pause never restores: the app always starts resumed.
        assert!(!control.paused());
        remove_from(key.path());
        let fresh = Control::with_settings_key(key.path());
        assert!(!fresh.zen());
        assert!(!fresh.graph());
        assert!(!fresh.paused());
    }
}
