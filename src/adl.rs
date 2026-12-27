//! AMD GPU temperature through the vendor user-mode ADL
//! (`atiadlxx.dll`). Loaded only when an AMD adapter is the selected GPU
//! provider; no kernel driver or service is added and the DLL is not bundled.
//! Struct layouts and the temperature fallback order mirror the official ADL
//! SDK and LibreHardwareMonitor's `AmdGpu`.

use crate::gpu::{AdapterInfo, PciAddress};
use std::ffi::c_void;
use std::ptr;
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapAlloc, HEAP_ZERO_MEMORY};

const DLL_NAME: &str = "atiadlxx.dll";
const ADL_OK: i32 = 0;
const ADL_MAX_PATH: usize = 256;
const ADL_PMLOG_MAX_SENSORS: usize = 256;
const ADL_MAX_ADAPTERS: usize = 64;
const AMD_PCI_VENDOR_ID: u16 = 0x1002;
const ADL_PMLOG_TEMPERATURE_EDGE: usize = 8;
const ADL_PMLOG_TEMPERATURE_GFX: usize = 28;
const ADL_ODN_EDGE: i32 = 1;
const ADL_ODN_HOTSPOT: i32 = 7;

type AdlMallocCallback = unsafe extern "system" fn(i32) -> *mut c_void;
type AdlMainControlCreate =
    unsafe extern "C" fn(AdlMallocCallback, i32, *mut *mut c_void) -> i32;
type AdlMainControlDestroy = unsafe extern "C" fn(*mut c_void) -> i32;
type AdlAdapterNumberOfAdaptersGet = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type AdlAdapterAdapterInfoGet =
    unsafe extern "C" fn(*mut c_void, *mut AdlAdapterInfo, i32) -> i32;
type AdlNewQueryPmLogDataGet =
    unsafe extern "C" fn(*mut c_void, i32, *mut AdlPmLogDataOutput) -> i32;
type AdlOverdriveNTemperatureGet = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32;
type AdlOverdrive5TemperatureGet =
    unsafe extern "C" fn(*mut c_void, i32, i32, *mut AdlTemperature) -> i32;

unsafe extern "system" fn adl_alloc(size: i32) -> *mut c_void {
    HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, size.max(1) as usize)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlAdapterInfo {
    size: i32,
    adapter_index: i32,
    udid: [u8; ADL_MAX_PATH],
    bus_number: i32,
    device_number: i32,
    function_number: i32,
    vendor_id: i32,
    adapter_name: [u8; ADL_MAX_PATH],
    display_name: [u8; ADL_MAX_PATH],
    present: i32,
    exist: i32,
    driver_path: [u8; ADL_MAX_PATH],
    driver_path_ext: [u8; ADL_MAX_PATH],
    pnp_string: [u8; ADL_MAX_PATH],
    os_display_index: i32,
}

impl AdlAdapterInfo {
    fn zeroed() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlSingleSensorData {
    supported: i32,
    value: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlPmLogDataOutput {
    size: i32,
    sensors: [AdlSingleSensorData; ADL_PMLOG_MAX_SENSORS],
}

impl AdlPmLogDataOutput {
    fn zeroed() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlTemperature {
    size: i32,
    temperature: i32,
}

pub struct AdlGpu {
    module: *mut c_void,
    destroy: AdlMainControlDestroy,
    context: *mut c_void,
    adapter_index: i32,
    query_pm_log: Option<AdlNewQueryPmLogDataGet>,
    overdrive_n: Option<AdlOverdriveNTemperatureGet>,
    overdrive5: Option<AdlOverdrive5TemperatureGet>,
    name: String,
}

impl AdlGpu {
    pub fn load(adapter: &AdapterInfo) -> Option<Self> {
        unsafe {
            let module = LoadLibraryExW(
                wide(DLL_NAME).as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }

            let result = (|| {
                let create: AdlMainControlCreate =
                    symbol(module, b"ADL2_Main_Control_Create\0")?;
                let destroy: AdlMainControlDestroy =
                    symbol(module, b"ADL2_Main_Control_Destroy\0")?;
                let number_of_adapters: AdlAdapterNumberOfAdaptersGet =
                    symbol(module, b"ADL2_Adapter_NumberOfAdapters_Get\0")?;
                let adapter_info_get: AdlAdapterAdapterInfoGet =
                    symbol(module, b"ADL2_Adapter_AdapterInfo_Get\0")?;
                let query_pm_log: Option<AdlNewQueryPmLogDataGet> =
                    optional_symbol(module, b"ADL2_New_QueryPMLogData_Get\0");
                let overdrive_n: Option<AdlOverdriveNTemperatureGet> =
                    optional_symbol(module, b"ADL2_OverdriveN_Temperature_Get\0");
                let overdrive5: Option<AdlOverdrive5TemperatureGet> =
                    optional_symbol(module, b"ADL2_Overdrive5_Temperature_Get\0");
                if query_pm_log.is_none() && overdrive_n.is_none() && overdrive5.is_none() {
                    return None;
                }

                let mut context: *mut c_void = ptr::null_mut();
                if create(adl_alloc, 1, &mut context) != ADL_OK || context.is_null() {
                    return None;
                }
                let guard = ContextGuard { context, destroy };

                let mut number = 0i32;
                if number_of_adapters(guard.context, &mut number) != ADL_OK || number <= 0 {
                    return None;
                }
                let count = (number as usize).min(ADL_MAX_ADAPTERS);
                let byte_size = count.checked_mul(std::mem::size_of::<AdlAdapterInfo>())?;
                let byte_size = i32::try_from(byte_size).ok()?;
                let mut adapters = vec![AdlAdapterInfo::zeroed(); count];
                if adapter_info_get(guard.context, adapters.as_mut_ptr(), byte_size) != ADL_OK {
                    return None;
                }

                let chosen = choose_adl_adapter(&adapters, adapter.pci)?;
                let info = &adapters[chosen];
                let adapter_index = info.adapter_index;
                let name = c_string(&info.adapter_name);
                let name = if name.is_empty() {
                    adapter.name.clone()
                } else {
                    name
                };
                let context = guard.disarm();

                Some(Self {
                    module,
                    destroy,
                    context,
                    adapter_index,
                    query_pm_log,
                    overdrive_n,
                    overdrive5,
                    name,
                })
            })();

            if result.is_none() {
                FreeLibrary(module);
            }
            result
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn temperature_c(&self) -> Option<f32> {
        unsafe {
            if let Some(query_pm_log) = self.query_pm_log {
                let mut data = AdlPmLogDataOutput::zeroed();
                if query_pm_log(self.context, self.adapter_index, &mut data) == ADL_OK {
                    if let Some(temperature) = decode_pm_log(&data) {
                        return Some(temperature);
                    }
                }
            }
            if let Some(overdrive_n) = self.overdrive_n {
                let mut raw = 0i32;
                if overdrive_n(self.context, self.adapter_index, ADL_ODN_EDGE, &mut raw)
                    == ADL_OK
                {
                    if let Some(temperature) = decode_odn_edge(raw) {
                        return Some(temperature);
                    }
                }
                let mut raw = 0i32;
                if overdrive_n(
                    self.context,
                    self.adapter_index,
                    ADL_ODN_HOTSPOT,
                    &mut raw,
                ) == ADL_OK
                {
                    if let Some(temperature) = decode_odn_hotspot(raw) {
                        return Some(temperature);
                    }
                }
            }
            if let Some(overdrive5) = self.overdrive5 {
                let mut temperature = AdlTemperature {
                    size: std::mem::size_of::<AdlTemperature>() as i32,
                    temperature: 0,
                };
                if overdrive5(
                    self.context,
                    self.adapter_index,
                    0,
                    &mut temperature,
                ) == ADL_OK
                {
                    return Some(decode_od5_temperature(temperature.temperature));
                }
            }
            None
        }
    }
}

impl Drop for AdlGpu {
    fn drop(&mut self) {
        unsafe {
            if !self.context.is_null() {
                (self.destroy)(self.context);
                self.context = ptr::null_mut();
            }
            if !self.module.is_null() {
                FreeLibrary(self.module);
                self.module = ptr::null_mut();
            }
        }
    }
}

struct ContextGuard {
    context: *mut c_void,
    destroy: AdlMainControlDestroy,
}

impl ContextGuard {
    fn disarm(mut self) -> *mut c_void {
        let context = self.context;
        self.context = ptr::null_mut();
        context
    }
}

impl Drop for ContextGuard {
    fn drop(&mut self) {
        if !self.context.is_null() {
            unsafe {
                (self.destroy)(self.context);
            }
        }
    }
}

fn adapter_vendor(info: &AdlAdapterInfo) -> Option<u16> {
    // ADL's iVendorID is wrong on some Windows systems; prefer PCI_VEN_ from
    // the UDID string like LibreHardwareMonitor, falling back to iVendorID.
    parse_pci_ven(&c_string(&info.udid)).or_else(|| u16::try_from(info.vendor_id).ok())
}

fn choose_adl_adapter(infos: &[AdlAdapterInfo], target: Option<PciAddress>) -> Option<usize> {
    let is_amd_present = |info: &AdlAdapterInfo| {
        info.present != 0 && adapter_vendor(info) == Some(AMD_PCI_VENDOR_ID)
    };
    if let Some(target) = target {
        let matching = infos.iter().enumerate().find(|(_, info)| {
            is_amd_present(info)
                && info.bus_number == i32::from(target.bus)
                && info.device_number == i32::from(target.device)
                && info.function_number == i32::from(target.function)
        });
        if let Some((index, _)) = matching {
            return Some(index);
        }
    }
    infos.iter().position(is_amd_present)
}

fn parse_pci_ven(udid: &str) -> Option<u16> {
    let upper = udid.to_ascii_uppercase();
    let start = upper.find("PCI_VEN_")? + "PCI_VEN_".len();
    let digits: String = upper[start..]
        .chars()
        .take_while(|character| character.is_ascii_hexdigit())
        .take(4)
        .collect();
    if digits.is_empty() {
        None
    } else {
        u16::from_str_radix(&digits, 16).ok()
    }
}

fn decode_pm_log(data: &AdlPmLogDataOutput) -> Option<f32> {
    for index in [ADL_PMLOG_TEMPERATURE_EDGE, ADL_PMLOG_TEMPERATURE_GFX] {
        if let Some(sensor) = data.sensors.get(index) {
            if sensor.supported != 0 {
                return Some(sensor.value as f32);
            }
        }
    }
    None
}

fn decode_odn_edge(raw: i32) -> Option<f32> {
    (-256_000..=256_000)
        .contains(&raw)
        .then_some((raw as f64 * 0.001) as f32)
}

fn decode_odn_hotspot(raw: i32) -> Option<f32> {
    (-256..=256).contains(&raw).then_some(raw as f32)
}

fn decode_od5_temperature(raw: i32) -> f32 {
    (raw as f64 * 0.001) as f32
}

fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

unsafe fn symbol<T: Copy>(module: *mut c_void, name: &'static [u8]) -> Option<T> {
    let address = GetProcAddress(module, name.as_ptr());
    if address.is_none() {
        None
    } else {
        Some(std::mem::transmute_copy(&address))
    }
}

unsafe fn optional_symbol<T: Copy>(module: *mut c_void, name: &'static [u8]) -> Option<T> {
    let address = GetProcAddress(module, name.as_ptr());
    if address.is_none() {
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
    use std::mem::{offset_of, size_of};

    #[test]
    fn canonical_adl_layouts_match_sdk_offsets_and_sizes() {
        assert_eq!(size_of::<AdlAdapterInfo>(), 1572);
        assert_eq!(offset_of!(AdlAdapterInfo, udid), 8);
        assert_eq!(offset_of!(AdlAdapterInfo, bus_number), 264);
        assert_eq!(offset_of!(AdlAdapterInfo, vendor_id), 276);
        assert_eq!(offset_of!(AdlAdapterInfo, adapter_name), 280);
        assert_eq!(offset_of!(AdlAdapterInfo, display_name), 536);
        assert_eq!(offset_of!(AdlAdapterInfo, present), 792);
        assert_eq!(offset_of!(AdlAdapterInfo, driver_path), 800);
        assert_eq!(offset_of!(AdlAdapterInfo, driver_path_ext), 1056);
        assert_eq!(offset_of!(AdlAdapterInfo, pnp_string), 1312);
        assert_eq!(offset_of!(AdlAdapterInfo, os_display_index), 1568);

        assert_eq!(size_of::<AdlSingleSensorData>(), 8);
        assert_eq!(size_of::<AdlPmLogDataOutput>(), 2052);
        assert_eq!(offset_of!(AdlPmLogDataOutput, sensors), 4);
        assert_eq!(size_of::<AdlTemperature>(), 8);
    }

    #[test]
    fn pci_vendor_is_parsed_from_udid_case_insensitively() {
        assert_eq!(
            parse_pci_ven("PCI_VEN_1002&DEV_744C&SUBSYS_0E3A1002"),
            Some(0x1002)
        );
        assert_eq!(
            parse_pci_ven("pci_ven_10de&dev_2684"),
            Some(0x10DE)
        );
        assert_eq!(parse_pci_ven("PCI_VEN_1002"), Some(0x1002));
        assert_eq!(parse_pci_ven("PCI\\VEN_1002&DEV_744C"), None);
        assert_eq!(parse_pci_ven("PCI_VEN_"), None);
        assert_eq!(parse_pci_ven(""), None);
    }

    fn adapter_info(
        adapter_index: i32,
        udid: &str,
        bus: i32,
        device: i32,
        function: i32,
        vendor_id: i32,
        present: i32,
    ) -> AdlAdapterInfo {
        let mut info = AdlAdapterInfo::zeroed();
        info.adapter_index = adapter_index;
        let udid_bytes = udid.as_bytes();
        info.udid[..udid_bytes.len()].copy_from_slice(udid_bytes);
        info.bus_number = bus;
        info.device_number = device;
        info.function_number = function;
        info.vendor_id = vendor_id;
        info.present = present;
        info
    }

    #[test]
    fn adl_adapter_selection_prefers_bdf_match_and_parses_udid_vendor() {
        let nvidia = adapter_info(0, "PCI_VEN_10DE&DEV_2684", 1, 0, 0, 0x10DE, 1);
        // AMD adapter with corrupted iVendorID; UDID still identifies it.
        let amd_igpu = adapter_info(1, "PCI_VEN_1002&DEV_164E", 5, 0, 0, 0, 1);
        let amd_dgpu = adapter_info(2, "PCI_VEN_1002&DEV_744C", 3, 0, 0, 0, 1);
        let infos = [nvidia, amd_igpu, amd_dgpu];

        let dgpu_address = PciAddress {
            bus: 3,
            device: 0,
            function: 0,
        };
        assert_eq!(choose_adl_adapter(&infos, Some(dgpu_address)), Some(2));

        let unknown = PciAddress {
            bus: 9,
            device: 0,
            function: 0,
        };
        assert_eq!(choose_adl_adapter(&infos, Some(unknown)), Some(1));
        assert_eq!(choose_adl_adapter(&infos, None), Some(1));
    }

    #[test]
    fn adl_adapter_selection_requires_present_amd_adapter() {
        let absent = adapter_info(0, "PCI_VEN_1002&DEV_744C", 3, 0, 0, 0x1002, 0);
        let nvidia = adapter_info(1, "PCI_VEN_10DE&DEV_2684", 1, 0, 0, 0x10DE, 1);
        let infos = [absent, nvidia];
        let address = PciAddress {
            bus: 3,
            device: 0,
            function: 0,
        };
        assert_eq!(choose_adl_adapter(&infos, Some(address)), None);
        assert_eq!(choose_adl_adapter(&infos, None), None);
        assert_eq!(choose_adl_adapter(&[], None), None);
    }

    #[test]
    fn pmlog_prefers_edge_then_falls_back_to_gfx_when_supported() {
        let mut data = AdlPmLogDataOutput::zeroed();
        assert_eq!(decode_pm_log(&data), None);

        data.sensors[ADL_PMLOG_TEMPERATURE_GFX] = AdlSingleSensorData {
            supported: 1,
            value: 61,
        };
        assert_eq!(decode_pm_log(&data), Some(61.0));

        data.sensors[ADL_PMLOG_TEMPERATURE_EDGE] = AdlSingleSensorData {
            supported: 0,
            value: 999,
        };
        assert_eq!(decode_pm_log(&data), Some(61.0));

        data.sensors[ADL_PMLOG_TEMPERATURE_EDGE] = AdlSingleSensorData {
            supported: 1,
            value: 55,
        };
        assert_eq!(decode_pm_log(&data), Some(55.0));
    }

    #[test]
    fn overdrive_n_temperatures_apply_lhm_ranges_and_scales() {
        assert_eq!(decode_odn_edge(54_000), Some(54.0));
        assert_eq!(decode_odn_edge(256_000), Some(256.0));
        assert_eq!(decode_odn_edge(-256_000), Some(-256.0));
        assert_eq!(decode_odn_edge(256_001), None);
        assert_eq!(decode_odn_edge(-256_001), None);

        assert_eq!(decode_odn_hotspot(110), Some(110.0));
        assert_eq!(decode_odn_hotspot(256), Some(256.0));
        assert_eq!(decode_odn_hotspot(-256), Some(-256.0));
        assert_eq!(decode_odn_hotspot(54_000), None);
        assert_eq!(decode_odn_hotspot(257), None);
        assert_eq!(decode_odn_hotspot(-257), None);

        assert_eq!(decode_od5_temperature(54_000), 54.0);
    }
}
