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

impl Sensors {
    pub fn with_options(gpu_enabled: bool, cpu_enabled: bool, allow_cpu_install: bool) -> Self {
        // Hardware detection phase: CPUID and SetupAPI/registry inventory only.
        // No PawnIO device is opened and no vendor DLL is loaded yet.
        let identity = cpu_enabled.then(CpuIdentity::read);
        let adapters: Option<Vec<AdapterInfo>> = gpu_enabled.then(gpu::detect_adapters);

        // Provider-load phase: only the matching CPU module and at most the
        // single highest-priority GPU provider can be loaded.
        let (cpu, cpu_status) = match identity {
            None => (None, "CPU provider disabled".to_owned()),
            Some(identity) => match identity.kind() {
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
            },
        };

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
    fn gpu_load_after_two_live_samples() {
        let mut sensors = Sensors::with_options(true, true, false);
        eprintln!("gpu_status={}", sensors.gpu_status());
        let first = sensors.sample();
        eprintln!("sample1 gpu_load={:?} cpu_load={:?}", first.gpu_load, first.cpu_load);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let second = sensors.sample();
        eprintln!("sample2 gpu_load={:?} cpu_load={:?}", second.gpu_load, second.cpu_load);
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
}
