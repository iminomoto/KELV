//! Minimal direct NVAPI binding (no NVML, no nvml-wrapper dependency).
//!
//! NVAPI exports one public query function; the rest of the API is reached by
//! documented interface IDs. These IDs and the thermal layout match the ones
//! used by LibreHardwareMonitor.

use std::ffi::{c_void, CStr};
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type NvStatus = i32;
type NvPhysicalGpuHandle = usize;
type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;
type Initialize = unsafe extern "C" fn() -> NvStatus;
type Unload = unsafe extern "C" fn() -> NvStatus;
type EnumPhysicalGpus = unsafe extern "C" fn(*mut NvPhysicalGpuHandle, *mut u32) -> NvStatus;
type GetThermalSettings =
    unsafe extern "C" fn(NvPhysicalGpuHandle, i32, *mut ThermalSettings) -> NvStatus;
type GetFullName = unsafe extern "C" fn(NvPhysicalGpuHandle, *mut i8) -> NvStatus;
type RegisterUtilization = unsafe extern "C" fn(NvPhysicalGpuHandle, *mut c_void) -> NvStatus;

// Latest graphics-domain utilization from the periodic callback, as
// (percent * 100, timestamp microseconds). Written by the driver thread.
static UTIL_LATEST: std::sync::Mutex<Option<(u32, u64)>> = std::sync::Mutex::new(None);

// NV_GPU_CLIENT_CALLBACK_UTILIZATION_DATA_V1 (pack 8): super(72) then
// numUtils at 72, timestamp at 80, utils at 152, entry stride 72 with
// utilId at +0 and utilizationPercent (percent * 100) at +4.
extern "C" fn utilization_callback(_handle: NvPhysicalGpuHandle, data: *mut c_void) {
    if data.is_null() {
        return;
    }
    let num_utils = unsafe { std::ptr::read(data.add(72) as *const u32) };
    let timestamp = unsafe { std::ptr::read(data.add(80) as *const u64) };
    for i in 0..num_utils.min(4) {
        let entry = unsafe { data.add(152 + i as usize * 72) };
        let util_id = unsafe { std::ptr::read(entry as *const u32) };
        if util_id == 0 {
            let pct = unsafe { std::ptr::read(entry.add(4) as *const u32) };
            if let Ok(mut guard) = UTIL_LATEST.lock() {
                *guard = Some((pct, timestamp));
            }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ThermalSensor {
    controller: u32,
    default_min_temp: u32,
    default_max_temp: u32,
    current_temp: u32,
    target: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ThermalSettings {
    version: u32,
    count: u32,
    sensors: [ThermalSensor; 3],
}

pub struct NvApi {
    module: *mut c_void,
    unload: Option<Unload>,
    get_thermal_settings: GetThermalSettings,
    register_utilization: Option<RegisterUtilization>,
    handle: NvPhysicalGpuHandle,
    pub name: String,
}

impl NvApi {
    pub fn load() -> Option<Self> {
        unsafe {
            let module = LoadLibraryExW(
                wide("nvapi64.dll").as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }

            let result = (|| {
                let query: QueryInterface = symbol(module, b"nvapi_QueryInterface\0")?;
                let initialize: Initialize = interface(query, 0x0150E828)?;
                let unload: Option<Unload> = interface(query, 0xD22BDD7E);
                let enum_gpus: EnumPhysicalGpus = interface(query, 0xE5AC921F)?;
                let get_thermal_settings: GetThermalSettings = interface(query, 0xE3640A56)?;
                let get_full_name: GetFullName = interface(query, 0xCEEE8E9F)?;
                let register_utilization: Option<RegisterUtilization> = interface(query, 0xADEEAF67);

                if initialize() != 0 {
                    return None;
                }

                let mut handles = [0usize; 64];
                let mut count = 0u32;
                if enum_gpus(handles.as_mut_ptr(), &mut count) != 0 || count == 0 {
                    if let Some(unload) = unload {
                        unload();
                    }
                    return None;
                }
                let handle = handles[0];

                let mut buffer = [0i8; 64];
                let name = if get_full_name(handle, buffer.as_mut_ptr()) == 0 {
                    CStr::from_ptr(buffer.as_ptr())
                        .to_string_lossy()
                        .into_owned()
                } else {
                    "NVIDIA GPU".to_owned()
                };

                Some(Self {
                    module,
                    unload,
                    get_thermal_settings,
                    register_utilization,
                    handle,
                    name,
                })
            })();

            if result.is_none() {
                FreeLibrary(module);
            }
            result
        }
    }

    /// Register the periodic utilization callback (graphics domain). The
    /// driver then pushes samples; `utilization_percent` reads the latest.
    pub fn register_utilization(&self, period_ms: u32) -> bool {
        let Some(register) = self.register_utilization else {
            return false;
        };
        // NV_GPU_CLIENT_UTILIZATION_PERIODIC_CALLBACK_SETTINGS_V1: the
        // driver accepts sizeof 224. version at 0, pCallbackParam at 8,
        // period at 80, callback pointer at 152.
        let mut settings = [0u8; 224];
        settings[0..4].copy_from_slice(&(224u32 | (1 << 16)).to_le_bytes());
        settings[8..16].copy_from_slice(&(utilization_callback as *const () as usize).to_le_bytes());
        settings[80..84].copy_from_slice(&period_ms.to_le_bytes());
        settings[152..160].copy_from_slice(&(utilization_callback as *const () as usize).to_le_bytes());
        unsafe { register(self.handle, settings.as_mut_ptr() as *mut c_void) == 0 }
    }

    pub fn utilization_percent(&self) -> Option<f32> {
        UTIL_LATEST.lock().ok()?.map(|(pct, _)| pct as f32 / 100.0)
    }

    pub fn temperature_c(&self) -> Option<f32> {
        // MAKE_NVAPI_VERSION(ThermalSettings, 1): byte size | (version << 16).
        let mut settings = ThermalSettings {
            version: (std::mem::size_of::<ThermalSettings>() as u32) | (1 << 16),
            ..ThermalSettings::default()
        };
        let result = unsafe { (self.get_thermal_settings)(self.handle, 0, &mut settings) };
        if result == 0 && settings.count > 0 {
            Some(settings.sensors[0].current_temp as f32)
        } else {
            None
        }
    }
}

impl Drop for NvApi {
    fn drop(&mut self) {
        unsafe {
            if let Some(register) = self.register_utilization {
                let mut settings = [0u8; 224];
                settings[0..4].copy_from_slice(&(224u32 | (1 << 16)).to_le_bytes());
                register(self.handle, settings.as_mut_ptr() as *mut c_void);
            }
            if let Some(unload) = self.unload {
                unload();
            }
            FreeLibrary(self.module);
        }
    }
}

unsafe fn symbol<T: Copy>(module: *mut c_void, name: &'static [u8]) -> Option<T> {
    let address = GetProcAddress(module, name.as_ptr());
    if address.is_none() {
        None
    } else {
        Some(std::mem::transmute_copy(&address))
    }
}

unsafe fn interface<T: Copy>(query: QueryInterface, id: u32) -> Option<T> {
    let address = query(id);
    if address.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy(&address))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utilization_callback_reports_live_values() {
        let Some(api) = NvApi::load() else {
            eprintln!("nvapi not available");
            return;
        };
        let registered = api.register_utilization(1000);
        eprintln!("registered={} util0={:?}", registered, api.utilization_percent());
        std::thread::sleep(std::time::Duration::from_secs(3));
        eprintln!("util1={:?}", api.utilization_percent());
        std::thread::sleep(std::time::Duration::from_secs(2));
        eprintln!("util2={:?}", api.utilization_percent());
    }
}
