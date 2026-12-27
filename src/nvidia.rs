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
