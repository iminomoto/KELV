//! Sensor providers: Win32 RAM, one hardware-gated GPU provider, and the
//! matching signed-PawnIO CPU provider. Unsupported hardware, disabled
//! providers, or unavailable vendor libraries degrade independently to `None`.

use crate::amd::AmdCpu;
use crate::cpu::{CpuIdentity, CpuKind};
use crate::gpu::{self, AdapterInfo, GpuProvider};
use crate::intel::IntelCpu;
use crate::pdh::{self, GpuLoad, SystemTimes};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub cpu_c: Option<f32>,
    pub gpu_c: Option<f32>,
    pub cpu_load: Option<f32>,
    pub gpu_load: Option<f32>,
    pub ram_pct: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub gpu_name: Option<String>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            cpu_c: None,
            gpu_c: None,
            cpu_load: None,
            gpu_load: None,
            ram_pct: 0.0,
            ram_used_gb: 0.0,
            ram_total_gb: 0.0,
            gpu_name: None,
        }
    }
}

pub enum CpuProvider {
    Amd(AmdCpu),
    Intel(IntelCpu),
}

impl CpuProvider {
    pub fn temperature_c(&self) -> Option<f32> {
        match self {
            Self::Amd(cpu) => cpu.temperature_c(),
            Self::Intel(cpu) => cpu.temperature_c(),
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::Amd(cpu) => cpu.description(),
            Self::Intel(cpu) => cpu.description(),
        }
    }

    pub fn driver_label(&self) -> String {
        match self {
            Self::Amd(cpu) => cpu.driver_label(),
            Self::Intel(cpu) => cpu.driver_label(),
        }
    }
}

fn loaded_cpu(cpu: CpuProvider) -> (Option<CpuProvider>, String) {
    let status = format!("{}; {}", cpu.description(), cpu.driver_label());
    (Some(cpu), status)
}

pub struct Sensors {
    cpu: Option<CpuProvider>,
    gpu: Option<GpuProvider>,
    gpu_load: Option<GpuLoad>,
    cpu_times: Option<SystemTimes>,
    cpu_status: String,
    gpu_status: String,
}

fn load_cpu_provider(
    cpu_enabled: bool,
    allow_cpu_install: bool,
    read_identity: impl FnOnce() -> CpuIdentity,
) -> (Option<CpuProvider>, String) {
    if !cpu_enabled {
        return (None, "CPU provider disabled".to_owned());
    }
    let identity = read_identity();
    match identity.kind() {
        CpuKind::Amd => match AmdCpu::load(&identity, allow_cpu_install) {
            Ok(cpu) => loaded_cpu(CpuProvider::Amd(cpu)),
            Err(error) => (None, format!("CPU unavailable: {error}")),
        },
        CpuKind::Intel => match IntelCpu::load(&identity, allow_cpu_install) {
            Ok(cpu) => loaded_cpu(CpuProvider::Intel(cpu)),
            Err(error) => (None, format!("CPU unavailable: {error}")),
        },
        CpuKind::Unsupported => (
            None,
            format!(
                "CPU unsupported: {} ({} family 0x{:02X}, model 0x{:02X})",
                identity.name, identity.vendor, identity.family, identity.model
            ),
        ),
    }
}

impl Sensors {
    pub fn with_options(gpu_enabled: bool, cpu_enabled: bool, allow_cpu_install: bool) -> Self {
        // Hardware detection phase: SetupAPI/registry inventory and, only when
        // the CPU path is enabled, CPUID identity. No PawnIO device is opened
        // and no vendor DLL is loaded yet.
        let adapters: Option<Vec<AdapterInfo>> = gpu_enabled.then(gpu::detect_adapters);
        // Provider-load phase: CPUID is read lazily only for an enabled CPU
        // path, and only the matching CPU module plus at most the single
        // highest-priority GPU provider can be loaded.
        let (cpu, cpu_status) =
            load_cpu_provider(cpu_enabled, allow_cpu_install, CpuIdentity::read);

        let gpu_init = gpu::load_from_inventory(gpu_enabled, adapters.as_deref().unwrap_or(&[]));
        // NVIDIA GPU load comes from the periodic utilization callback
        // registered at load time; PDH GPU Engine counters are the fallback
        // for other providers, gated on the same GPU enable flag.
        let gpu_load = match &gpu_init.provider {
            Some(GpuProvider::Nvidia(_)) => None,
            _ => gpu_enabled.then(GpuLoad::new).flatten(),
        };

        Self {
            cpu,
            gpu: gpu_init.provider,
            gpu_load,
            cpu_times: None,
            cpu_status,
            gpu_status: gpu_init.status,
        }
    }

    /// GPU adapter name for diagnostics/logging (`Snapshot.gpu_name`,
    /// `--self-test`); the panel renderer does not draw it.
    pub fn gpu_name(&self) -> Option<&str> {
        self.gpu.as_ref().map(GpuProvider::name)
    }

    pub fn gpu_status(&self) -> &str {
        &self.gpu_status
    }

    pub fn cpu_status(&self) -> &str {
        &self.cpu_status
    }

    pub fn cpu(&self) -> Option<&CpuProvider> {
        self.cpu.as_ref()
    }

    pub fn sample(&mut self) -> Snapshot {
        let mut snapshot = Snapshot {
            gpu_name: self.gpu_name().map(str::to_owned),
            ..Snapshot::default()
        };

        // Same Win32 source as the C# application.
        let mut memory: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        memory.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut memory) } != 0 {
            const GIB: f64 = 1_073_741_824.0;
            snapshot.ram_pct = memory.dwMemoryLoad as f32;
            snapshot.ram_total_gb = (memory.ullTotalPhys as f64 / GIB) as f32;
            snapshot.ram_used_gb =
                ((memory.ullTotalPhys - memory.ullAvailPhys) as f64 / GIB) as f32;
        }

        if let Some(gpu) = &self.gpu {
            snapshot.gpu_c = gpu.temperature_c();
        }
        if let Some(cpu) = &self.cpu {
            snapshot.cpu_c = cpu.temperature_c();
        }

        // CPU utilization from GetSystemTimes deltas (first sample only
        // establishes the baseline, so it reports no load yet).
        match self.cpu_times {
            Some(prev) => {
                if let Some(next) = pdh::read_system_times() {
                    snapshot.cpu_load = pdh::cpu_load_percent(prev, next);
                    self.cpu_times = Some(next);
                }
            }
            None => {
                self.cpu_times = pdh::read_system_times();
            }
        }

        match &self.gpu {
            Some(GpuProvider::Nvidia(provider)) => {
                snapshot.gpu_load = provider.utilization_percent();
            }
            _ => {
                if let Some(gpu_load) = &mut self.gpu_load {
                    snapshot.gpu_load = gpu_load.load();
                }
            }
        }

        snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires live GPU/CPU telemetry"]
    fn gpu_load_after_two_live_samples() {
        let _hardware = crate::test_support::hardware_lock();
        let mut sensors = Sensors::with_options(true, true, false);
        let first = sensors.sample();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let second = sensors.sample();

        for (label, sample) in [("first", &first), ("second", &second)] {
            for (name, value) in [
                ("cpu_load", sample.cpu_load),
                ("gpu_load", sample.gpu_load),
            ] {
                if let Some(percent) = value {
                    assert!(
                        (0.0..=100.0).contains(&percent),
                        "{label} {name} out of range: {percent}"
                    );
                }
            }
        }
        let cpu_load = second.cpu_load.expect("CPU load available after two samples");
        assert!(
            (0.0..=100.0).contains(&cpu_load),
            "CPU load out of range: {cpu_load}"
        );
        let gpu_load = second
            .gpu_load
            .expect("GPU load available after two samples when a GPU provider is loaded");
        assert!(
            (0.0..=100.0).contains(&gpu_load),
            "GPU load out of range: {gpu_load}"
        );
    }

    #[test]
    fn disabled_providers_report_disabled_without_opening_drivers() {
        let mut sensors = Sensors::with_options(false, false, false);
        assert_eq!(sensors.gpu_status(), "GPU provider disabled");
        assert_eq!(sensors.cpu_status(), "CPU provider disabled");
        assert!(sensors.cpu().is_none());
        assert!(sensors.gpu_name().is_none());

        let snapshot = sensors.sample();
        assert!(snapshot.cpu_c.is_none());
        assert!(snapshot.gpu_c.is_none());
        assert!(snapshot.gpu_name.is_none());
    }

    #[test]
    fn disabled_cpu_path_does_not_read_cpu_identity() {
        let mut read = false;
        let (cpu, status) = load_cpu_provider(false, false, || {
            read = true;
            panic!("CPU identity must not be read when the CPU path is disabled");
        });
        assert!(!read);
        assert!(cpu.is_none());
        assert_eq!(status, "CPU provider disabled");
    }

    #[test]
    fn enabled_cpu_path_reads_identity_once() {
        let mut reads = 0;
        let (cpu, status) = load_cpu_provider(true, false, || {
            reads += 1;
            CpuIdentity {
                vendor: "TestVendor".to_owned(),
                name: "Unsupported Test CPU".to_owned(),
                family: 0,
                model: 0,
            }
        });
        assert_eq!(reads, 1);
        assert!(cpu.is_none());
        assert!(status.starts_with("CPU unsupported:"));
    }
}
