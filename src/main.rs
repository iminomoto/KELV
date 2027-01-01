// Release builds use the Windows GUI subsystem so launching from Explorer or a shortcut does not allocate a console window; `console::attach_output` keeps
// stdout/stderr working when the exe is started from a terminal.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adl;
mod amd;
mod app;
mod autostart;
mod console;
mod cpu;
mod deploy;
mod display;
mod frame;

mod gpu;
mod igcl;
mod instance;
mod intel;
mod logging;
mod metrics;
mod nvidia;
mod pawnio;
mod pdh;
mod protocol;
mod renderer;
mod sensors;
mod settings;
mod splash;
mod usb;
mod text;
mod tray;

use app::Control;
use renderer::Dashboard;
use sensors::{CpuProvider, Sensors, Snapshot};

#[cfg(test)]
mod test_support {
    /// Live hardware tests share global provider state (NVAPI registers one
    /// process-wide utilization callback). Hold this guard for the whole test
    /// so parallel test threads cannot unregister or clear each other's
    /// callback state; it also serializes live tests with offline ones.
    pub fn hardware_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn main() {
    console::attach_output();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let cleanup_mode = arguments.first().map(String::as_str) == Some("--cleanup");
    if cleanup_mode {
        // The detached uninstall helper must not initialize logging, create
        // %TEMP%\KELV, or write a log file after its cleanup pass.
        logging::disable_and_flush();
    } else {
        logging::prepare();
        logging::install_panic_hook();
    }
    let code = run(arguments);
    if cleanup_mode {
        logging::sweep_temp_artifacts();
    } else {
        logging::finish_cleanup();
    }
    if code != 0 {
        std::process::exit(code);
    }
}

fn run(arguments: Vec<String>) -> i32 {
    match arguments.first().map(String::as_str) {
        None => {
            if deploy::should_auto_deploy() {
                run_deploy(
                    true,
                    cpu_driver_enabled(&arguments),
                    gpu_driver_enabled(&arguments),
                )
            } else {
                run_tray_app(true, cpu_driver_enabled(&arguments), gpu_driver_enabled(&arguments))
            }
        }
        Some("--tray-no-usb") => run_tray_app(
            false,
            cpu_driver_enabled(&arguments),
            gpu_driver_enabled(&arguments),
        ),
        Some("--install") => run_deploy(
            true,
            cpu_driver_enabled(&arguments),
            gpu_driver_enabled(&arguments),
        ),
        Some("--uninstall") => run_uninstall(),
        Some("--cleanup") => {
            deploy::cleanup_after_uninstall();
            0
        }
        Some("--self-test") => {
            self_test(cpu_driver_enabled(&arguments), gpu_driver_enabled(&arguments))
        }
        Some("--dump-frame") => {
            let path = arguments
                .get(1)
                .map(String::as_str)
                .unwrap_or("kelv-frame.bmp");
            dump_frame(path)
        }
        Some("--dump-splash") => {
            let path = arguments
                .get(1)
                .map(String::as_str)
                .unwrap_or("kelv-splash.bmp");
            let step = arguments
                .get(2)
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(5);
            dump_splash(path, step)
        }
        Some("--benchmark") => {
            let seconds = arguments
                .get(1)
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(20)
                .clamp(2, 300);
            let use_gpu = gpu_driver_enabled(&arguments);
            let use_cpu = cpu_driver_enabled(&arguments);
            app::run_benchmark(seconds, use_gpu, use_cpu);
            0
        }
        Some("--help" | "-h" | "/?") => {
            print_help();
            0
        }
        Some("--version") => {
            println!("kelv {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Some(other) => {
            eprintln!("unknown argument: {other}\n");
            print_help();
            2
        }
    }
}

// CPU driver access (PawnIO auto-install/open) is opt-out so users can skip
/// kernel drivers completely with `--no-cpu` or `KELV_NO_CPU=1`.
fn cpu_disabled_value(value: Option<&str>) -> bool {
    matches!(
        value.map(|text| text.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

pub fn cpu_driver_env_enabled() -> bool {
    let env_value = std::env::var("KELV_NO_CPU").ok();
    !cpu_disabled_value(env_value.as_deref())
}

fn cpu_driver_enabled(arguments: &[String]) -> bool {
    !arguments.iter().any(|arg| arg == "--no-cpu") && cpu_driver_env_enabled()
}

/// Any `--no-gpu` flag disables all GPU providers.
fn gpu_driver_enabled(arguments: &[String]) -> bool {
    !arguments.iter().any(|arg| arg == "--no-gpu")
}

fn run_deploy(install_driver_now: bool, cpu_enabled: bool, gpu_enabled: bool) -> i32 {
    match deploy::deploy(install_driver_now, cpu_enabled, gpu_enabled) {
        Ok(report) => {
            for message in &report.messages {
                println!("{message}");
            }
            for warning in &report.warnings {
                eprintln!("warning: {warning}");
            }
            println!("log: {}", logging::install_log_path().display());
            if report.warnings.is_empty() {
                0
            } else {
                1
            }
        }
        Err(error) => {
            logging::install(&format!("deploy FAILED: {error}"));
            eprintln!("deploy failed: {error}");
            1
        }
    }
}

fn run_uninstall() -> i32 {
    match deploy::uninstall() {
        Ok(report) => {
            for message in &report.messages {
                println!("{message}");
            }
            0
        }
        Err(error) => {
            logging::install(&format!("uninstall FAILED: {error}"));
            eprintln!("uninstall failed: {error}");
            1
        }
    }
}

fn run_tray_app(usb_enabled: bool, cpu_enabled: bool, gpu_enabled: bool) -> i32 {
    let _instance = match instance::SingleInstance::acquire(instance::MUTEX_NAME) {
        Ok(Some(instance)) => instance,
        Ok(None) => {
            eprintln!("KELV: another instance is already running.");
            return 0;
        }
        Err(error) => {
            logging::crash("startup", &format!("single-instance mutex: {error}"));
            eprintln!("failed to create single-instance mutex: {error}");
            return 1;
        }
    };
    // Self-heal a missing Add/Remove Programs entry on installed launches.
    // Skip development runs (KELV_NODEPLOY=1), which never deploy.
    if deploy::is_installed_location()
        && std::env::var("KELV_NODEPLOY").ok().as_deref() != Some("1")
    {
        match deploy::ensure_uninstall_entry() {
            Ok(()) => {}
            Err(error) => {
                logging::install(&format!(
                    "tray: uninstall entry self-heal failed: {error}"
                ));
            }
        }
    }
    if usb_enabled {
        eprintln!(
            "KELV v{}: starting tray + panel stream.",
            env!("CARGO_PKG_VERSION")
        );
        eprintln!("Quit any other LM360 application first; only one application may stream to the panel.");
    } else {
        eprintln!(
            "KELV v{}: starting tray with USB disabled.",
            env!("CARGO_PKG_VERSION")
        );
    }
    if !cpu_enabled {
        eprintln!(
            "KELV: CPU driver disabled (--no-cpu / KELV_NO_CPU); CPU temperature will show --."
        );
    }
    if !gpu_enabled {
        eprintln!(
            "KELV: GPU provider disabled (--no-gpu); GPU temperature will show --."
        );
    }
    let control = Control::new();
    let worker_control = control.clone();
    let worker = std::thread::Builder::new()
        .name("kelv-stream".to_owned())
        .spawn(move || {
            app::stream_loop(worker_control, usb_enabled, cpu_enabled, gpu_enabled)
        });

    let worker = match worker {
        Ok(worker) => worker,
        Err(error) => {
            logging::crash("startup", &format!("stream worker: {error}"));
            eprintln!("failed to start stream worker: {error}");
            return 1;
        }
    };

    let result = tray::run(control.clone());
    control.exit();
    let worker = worker.join();
    console::shutdown_complete();
    console::uninstall();
    if worker.is_err() {
        logging::crash("worker", "stream worker panicked");
        eprintln!("stream worker panicked");
        return 1;
    }
    match result {
        Ok(()) => 0,
        Err(error) => {
            logging::crash("tray", &error);
            eprintln!("tray failed: {error}");
            1
        }
    }
}

fn self_test(cpu_enabled: bool, gpu_enabled: bool) -> i32 {
    println!("KELV self-test (USB is enumerated but never opened)\n");
    let mut failures = 0;

    let crc_ok = protocol::crc16_xmodem(&[0x06, 0x03, 0x61, 0x00]) == 0x46D2
        && protocol::command_packet(&[0x00, 0x01, 0x00, 0x58, 0x02, 0x00, 0x2C, 0x01])
            == protocol::FRAME_HEADER;
    report("protocol CRC + frame header", crc_ok, &mut failures);

    let zen = protocol::zen_packet(56.0);
    let zen_ok = zen.len() == 9
        && zen[3..7] == [0x03, 56, 0, 0]
        && protocol::crc16_xmodem(&zen[3..7]) == u16::from_le_bytes([zen[7], zen[8]]);
    report("zen command packet", zen_ok, &mut failures);

    let mut sensors = Sensors::with_options(gpu_enabled, cpu_enabled, false);
    let snapshot = sensors.sample();
    report(
        "Win32 RAM provider",
        snapshot.ram_total_gb > 0.0,
        &mut failures,
    );
    println!(
        "  RAM: {:.1}% ({:.1}/{} GB)",
        snapshot.ram_pct, snapshot.ram_used_gb, snapshot.ram_total_gb
    );
    match (&snapshot.gpu_name, snapshot.gpu_c) {
        (Some(name), Some(temp)) => println!("  GPU: {name}, {temp}°C"),
        _ => println!("  GPU: unavailable on this host (non-fatal)"),
    }
    println!("  GPU provider: {}", sensors.gpu_status());
    println!("  CPU provider: {}", sensors.cpu_status());
    match sensors.cpu() {
        Some(CpuProvider::Amd(amd)) => match amd.raw_temperature() {
            Some((raw, temperature)) => {
                println!("  AMD SMN 0x59800: 0x{raw:08X} -> {temperature:.3}°C");
                report(
                    "AMD CPU temperature readout",
                    temperature > -49.0 && temperature < 125.0,
                    &mut failures,
                );
            }
            None => report("AMD CPU temperature readout", false, &mut failures),
        },
        Some(CpuProvider::Intel(intel)) => match intel.raw_temperature() {
            Some((msr, raw, temperature)) => {
                println!("  Intel MSR 0x{msr:03X}: 0x{raw:016X} -> {temperature:.3}°C");
                report(
                    "Intel CPU temperature readout",
                    temperature > -128.0 && temperature < 256.0,
                    &mut failures,
                );
            }
            None => report("Intel CPU temperature readout", false, &mut failures),
        },
        None => {
            println!("  CPU: -- (optional provider unavailable or disabled; GPU/RAM remain usable)");
        }
    }

    let mut dashboard = Dashboard::new();
    dashboard.push(&snapshot, true);
    let frame = dashboard.render();
    let strict = frame.len() == protocol::FRAME_BYTES
        && frame
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pixel| pixel[0] == pixel[1] && (pixel[0] == 0 || pixel[0] == 0xFF));
    report(
        "320x240 strict 1-bit RGB565 renderer",
        strict,
        &mut failures,
    );

    let critical = Snapshot {
        cpu_c: Some(101.0),
        gpu_c: Some(90.0),
        ram_pct: 95.0,
        ..snapshot.clone()
    };
    dashboard.push(&critical, true);
    dashboard.invalidate();
    let critical_frame = dashboard.render();
    let critical_strict = critical_frame.len() == protocol::FRAME_BYTES
        && critical_frame
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pixel| pixel[0] == pixel[1] && (pixel[0] == 0 || pixel[0] == 0xFF));
    report("critical-state renderer", critical_strict, &mut failures);

    match usb::try_find_device_path() {
        Ok(Some(path)) => println!("  LM360 interface: present\n    {path}\n    (not opened)"),
        Ok(None) => println!("  LM360 interface: not found (non-fatal for off-hardware tests)"),
        Err(error) => {
            println!("  LM360 interface: enumeration failed: {error}");
            report("LM360 interface enumeration", false, &mut failures);
        }
    }

    println!();
    if failures == 0 {
        println!("SELF-TEST PASS");
        0
    } else {
        println!("SELF-TEST: {failures} failure(s)");
        1
    }
}

fn dump_frame(path: &str) -> i32 {
    let mut dashboard = Dashboard::new();
    let mut sample = Snapshot {
        cpu_c: Some(82.0),
        gpu_c: Some(78.0),
        cpu_load: None,
        gpu_load: None,
        ram_pct: 38.0,
        ram_used_gb: 12.4,
        ram_total_gb: 32.0,
        gpu_name: None,
    };
    // Seed session peaks, then the reference values from docs/dashboard.png.
    dashboard.push(&sample, true);
    sample.cpu_c = Some(53.0);
    sample.gpu_c = Some(44.0);
    dashboard.push(&sample, true);
    let frame = dashboard.render().to_vec();
    match write_bmp(path, &frame) {
        Ok(()) => {
            println!("wrote {path}");
            0
        }
        Err(error) => {
            eprintln!("failed to write {path}: {error}");
            1
        }
    }
}

fn dump_splash(path: &str, step: u32) -> i32 {
    let frame = splash::Splash::step(step);
    match write_bmp(path, frame.bytes()) {
        Ok(()) => {
            println!("wrote {path}");
            0
        }
        Err(error) => {
            eprintln!("failed to write {path}: {error}");
            1
        }
    }
}

fn write_bmp(path: &str, frame: &[u8]) -> std::io::Result<()> {
    let width = protocol::WIDTH;
    let height = protocol::HEIGHT;
    let row_bytes = width * 3;
    let padding = (4 - row_bytes % 4) % 4;
    let image_size = (row_bytes + padding) * height;
    let file_size = 14 + 40 + image_size;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    let zeros = [0u8; 3];
    for y in (0..height).rev() {
        for x in 0..width {
            let value = if frame[(y * width + x) * 2] != 0 { 255 } else { 0 };
            out.extend_from_slice(&[value, value, value]);
        }
        out.extend_from_slice(&zeros[..padding]);
    }
    std::fs::write(path, out)
}

fn report(name: &str, passed: bool, failures: &mut i32) {
    println!("{} {name}", if passed { "PASS" } else { "FAIL" });
    if !passed {
        *failures += 1;
    }
}

fn print_help() {
    println!(
        concat!(
            "kelv {}\n",
            "\n",
            "Usage:\n",
            "  kelv                 Install/update to %LOCALAPPDATA%\\KELV\\app, deploy-time\n",
            "                             install PawnIO if missing on a supported AMD/Intel CPU,\n",
            "                             and start tray + stream\n",
            "  kelv --install       Install/update explicitly (stops a running installed copy;\n",
            "                             installs PawnIO during deploy if missing)\n",
            "  kelv --uninstall     Remove the KELV boot task and installed copy\n",
            "  kelv --tray-no-usb   Start tray/render loop without opening USB\n",
            "  kelv --tray-no-usb --no-cpu\n",
            "                             Same, without loading or installing the CPU driver\n",
            "  kelv --tray-no-usb --no-gpu\n",
            "                             Same, without loading any GPU provider\n",
            "  kelv --self-test     Protocol, renderer, RAM/GPU/CPU checks; read-only (never\n",
            "                             opens USB or installs drivers)\n",
            "  kelv --self-test --no-cpu\n",
            "                             Same self-test without opening a CPU driver\n",
            "  kelv --self-test --no-gpu\n",
            "                             Same self-test without any GPU provider\n",
            "  kelv --benchmark 20  Headless 20 s render/sensor benchmark; never opens USB\n",
            "  kelv --benchmark 20 --no-gpu\n",
            "                             Same benchmark without any GPU provider\n",
            "  kelv --benchmark 20 --no-cpu\n",
            "                             Same benchmark without the CPU driver\n",
            "  kelv --dump-frame out.bmp\n",
            "                             Render the reference dashboard to a 24-bit BMP (development)\n",
            "  kelv --dump-splash out.bmp [0..8]\n",
            "                             Render the KELV boot splash (default step 5/8) to a 24-bit BMP\n",
            "  kelv --version       Print version\n",
            "\n",
            "Environment:\n",
            "  KELV_NODEPLOY=1           Run from this exe without installing/updating first\n",
            "  KELV_NO_CPU=1             Never open or install PawnIO/CPU drivers; CPU shows \"--\"\n",
            "\n",
            "Scope: NVIDIA discrete (direct NVAPI), AMD GPU (vendor user-mode ADL), Intel iGPU\n",
            "(vendor user-mode IGCL), AMD Family 17h/19h/1Ah CPU (SMN), and Intel Family 6 CPU\n",
            "(MSR) are supported. One GPU provider is selected per start: NVIDIA discrete -> AMD\n",
            "discrete -> Intel iGPU -> AMD iGPU. Unsupported or unavailable hardware shows \"--\"\n",
            "without affecting other sensors/tray/panel. CPU temperature uses the signed PawnIO\n",
            "driver (installed silently via official PawnIO_setup.exe during deploy/install on a\n",
            "supported CPU, and retried once at installed-tray startup if still missing) with only\n",
            "the matching LGPL-2.1 module (AMDFamily17 or IntelMSR). That module is verified\n",
            "against its pinned SHA-256 on every load; user-supplied copies are not loaded.\n",
            "GPU vendor DLLs are loaded only when selected; they are not bundled and add no\n",
            "kernel driver or service. See drivers/README.md.\n",
            "Logs: %LOCALAPPDATA%\\KELV\\logs\\install.log and crash.log\n",
            "Temp: %TEMP%\\KELV\\ (transient files removed after use/on exit)"
        ),
        env!("CARGO_PKG_VERSION")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_disable_env_values_are_recognized() {
        for value in ["1", "true", "TRUE", "yes", " on "] {
            assert!(cpu_disabled_value(Some(value)));
        }
        for value in [None, Some(""), Some("0"), Some("false"), Some("off"), Some("no")] {
            assert!(!cpu_disabled_value(value));
        }
    }

    #[test]
    fn gpu_opt_out_flag_disables_gpu_providers() {
        let flag = "--no-gpu";
        assert!(!gpu_driver_enabled(&[flag.to_owned()]));
        assert!(!gpu_driver_enabled(&[
            "--benchmark".to_owned(),
            "10".to_owned(),
            flag.to_owned(),
        ]));
        assert!(gpu_driver_enabled(&[]));
        assert!(gpu_driver_enabled(&["--benchmark".to_owned(), "10".to_owned()]));
    }
}