//! Intel integrated-GPU temperature through the vendor user-mode IGCL
//! (`ControlLib.dll`). Loaded only when the Intel iGPU is the selected GPU
//! provider; no kernel driver or service is added and the DLL is not bundled.
//! Struct layouts mirror the canonical `igcl_api.h` ABI.

use crate::gpu::{AdapterInfo, PciAddress};
use std::ffi::c_void;
use std::ptr;
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

const DLL_NAME: &str = "ControlLib.dll";
const MAX_DEVICES: usize = 64;
const CTL_IMPL_VERSION: u32 = (1 << 16) | 1;
const CTL_INIT_FLAG_USE_LEVEL_ZERO: u32 = 1;
const CTL_DEVICE_TYPE_GRAPHICS: u32 = 1;
const CTL_ADAPTER_PROPERTIES_FLAG_INTEGRATED: u32 = 1;
const CTL_RESULT_SUCCESS: i32 = 0;
const CTL_RESULT_ERROR_INVALID_SIZE: i32 = 0x4000_000F;

const CTL_DATA_TYPE_INT8: u32 = 0;
const CTL_DATA_TYPE_UINT8: u32 = 1;
const CTL_DATA_TYPE_INT16: u32 = 2;
const CTL_DATA_TYPE_UINT16: u32 = 3;
const CTL_DATA_TYPE_INT32: u32 = 4;
const CTL_DATA_TYPE_UINT32: u32 = 5;
const CTL_DATA_TYPE_INT64: u32 = 6;
const CTL_DATA_TYPE_UINT64: u32 = 7;
const CTL_DATA_TYPE_FLOAT: u32 = 8;
const CTL_DATA_TYPE_DOUBLE: u32 = 9;

type CtlInit = unsafe extern "C" fn(*mut CtlInitArgs, *mut *mut c_void) -> i32;
type CtlClose = unsafe extern "C" fn(*mut c_void) -> i32;
type CtlEnumerateDevices = unsafe extern "C" fn(*mut c_void, *mut u32, *mut *mut c_void) -> i32;
type CtlGetDeviceProperties =
    unsafe extern "C" fn(*mut c_void, *mut CtlDeviceAdapterProperties) -> i32;
type CtlPowerTelemetryGet = unsafe extern "C" fn(*mut c_void, *mut CtlPowerTelemetry) -> i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlApplicationId {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

impl CtlApplicationId {
    fn zeroed() -> Self {
        Self {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlInitArgs {
    size: u32,
    version: u8,
    app_version: u32,
    flags: u32,
    supported_version: u32,
    application_uid: CtlApplicationId,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlFirmwareVersion {
    major_version: u64,
    minor_version: u64,
    build_number: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlAdapterBdf {
    bus: u8,
    device: u8,
    function: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlDeviceAdapterProperties {
    size: u32,
    version: u8,
    device_id: *mut c_void,
    device_id_size: u32,
    device_type: u32,
    supported_subfunction_flags: u32,
    driver_version: u64,
    firmware_version: CtlFirmwareVersion,
    pci_vendor_id: u32,
    pci_device_id: u32,
    rev_id: u32,
    num_eus_per_sub_slice: u32,
    num_sub_slices_per_slice: u32,
    num_slices: u32,
    name: [u8; 100],
    graphics_adapter_properties: u32,
    frequency: u32,
    pci_subsys_id: u16,
    pci_subsys_vendor_id: u16,
    adapter_bdf: CtlAdapterBdf,
    num_xe_cores: u32,
    reserved: [u8; 108],
}

impl CtlDeviceAdapterProperties {
    fn zeroed() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

/// Layout-equivalent to the 8-byte `ctl_data_value_t` union; the value is
/// reinterpreted according to the telemetry item's `ctl_data_type_t`.
#[repr(C)]
#[derive(Clone, Copy)]
struct CtlDataValue {
    bits: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlOcTelemetryItem {
    b_supported: u8,
    units: u32,
    data_type: u32,
    value: CtlDataValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlPsuInfo {
    b_supported: u8,
    psu_type: u32,
    energy_counter: CtlOcTelemetryItem,
    voltage: CtlOcTelemetryItem,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlPowerTelemetry {
    size: u32,
    version: u8,
    time_stamp: CtlOcTelemetryItem,
    gpu_energy_counter: CtlOcTelemetryItem,
    gpu_voltage: CtlOcTelemetryItem,
    gpu_current_clock_frequency: CtlOcTelemetryItem,
    gpu_current_temperature: CtlOcTelemetryItem,
    global_activity_counter: CtlOcTelemetryItem,
    render_compute_activity_counter: CtlOcTelemetryItem,
    media_activity_counter: CtlOcTelemetryItem,
    gpu_power_limited: u8,
    gpu_temperature_limited: u8,
    gpu_current_limited: u8,
    gpu_voltage_limited: u8,
    gpu_utilization_limited: u8,
    vram_energy_counter: CtlOcTelemetryItem,
    vram_voltage: CtlOcTelemetryItem,
    vram_current_clock_frequency: CtlOcTelemetryItem,
    vram_current_effective_frequency: CtlOcTelemetryItem,
    vram_read_bandwidth_counter: CtlOcTelemetryItem,
    vram_write_bandwidth_counter: CtlOcTelemetryItem,
    vram_current_temperature: CtlOcTelemetryItem,
    vram_power_limited: u8,
    vram_temperature_limited: u8,
    vram_current_limited: u8,
    vram_voltage_limited: u8,
    vram_utilization_limited: u8,
    total_card_energy_counter: CtlOcTelemetryItem,
    psu: [CtlPsuInfo; 5],
    fan_speed: [CtlOcTelemetryItem; 5],
    gpu_vr_temp: CtlOcTelemetryItem,
    vram_vr_temp: CtlOcTelemetryItem,
    sa_vr_temp: CtlOcTelemetryItem,
    gpu_effective_clock: CtlOcTelemetryItem,
    gpu_over_voltage_percent: CtlOcTelemetryItem,
    gpu_power_percent: CtlOcTelemetryItem,
    gpu_temperature_percent: CtlOcTelemetryItem,
    vram_read_bandwidth: CtlOcTelemetryItem,
    vram_write_bandwidth: CtlOcTelemetryItem,
}

pub struct IgclGpu {
    module: *mut c_void,
    close: CtlClose,
    api_handle: *mut c_void,
    device_handle: *mut c_void,
    power_telemetry_get: CtlPowerTelemetryGet,
    name: String,
}

impl IgclGpu {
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
                let init: CtlInit = symbol(module, b"ctlInit\0")?;
                let close: CtlClose = symbol(module, b"ctlClose\0")?;
                let enumerate: CtlEnumerateDevices = symbol(module, b"ctlEnumerateDevices\0")?;
                let get_properties: CtlGetDeviceProperties =
                    symbol(module, b"ctlGetDeviceProperties\0")?;
                let power_telemetry_get: CtlPowerTelemetryGet =
                    symbol(module, b"ctlPowerTelemetryGet\0")?;

                let mut init_args = CtlInitArgs {
                    size: std::mem::size_of::<CtlInitArgs>() as u32,
                    version: 0,
                    app_version: CTL_IMPL_VERSION,
                    flags: CTL_INIT_FLAG_USE_LEVEL_ZERO,
                    supported_version: 0,
                    application_uid: CtlApplicationId::zeroed(),
                };
                let mut api_handle: *mut c_void = ptr::null_mut();
                if init(&mut init_args, &mut api_handle) != CTL_RESULT_SUCCESS
                    || api_handle.is_null()
                {
                    return None;
                }
                let guard = ApiGuard { api_handle, close };

                let mut count = 0u32;
                if enumerate(guard.api_handle, &mut count, ptr::null_mut()) != CTL_RESULT_SUCCESS
                    || count == 0
                {
                    return None;
                }
                let capacity = (count as usize).min(MAX_DEVICES);
                let mut handles = vec![ptr::null_mut::<c_void>(); capacity];
                let mut actual = capacity as u32;
                if enumerate(guard.api_handle, &mut actual, handles.as_mut_ptr())
                    != CTL_RESULT_SUCCESS
                {
                    return None;
                }
                handles.truncate((actual as usize).min(capacity));
                handles.retain(|handle| !handle.is_null());

                let devices: Vec<IntegratedDevice> = handles
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &handle)| {
                        let properties = query_properties(get_properties, handle)?;
                        is_integrated_graphics(&properties).then(|| IntegratedDevice {
                            handle: index,
                            name: device_name(&properties.name),
                            bdf: bdf_from_properties(&properties),
                        })
                    })
                    .collect();
                let chosen = choose_integrated(&devices, adapter.pci)?;
                let device_handle = handles[chosen.handle];
                let name = if chosen.name.is_empty() {
                    adapter.name.clone()
                } else {
                    chosen.name.clone()
                };
                let api_handle = guard.disarm();

                Some(Self {
                    module,
                    close,
                    api_handle,
                    device_handle,
                    power_telemetry_get,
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
        let mut telemetry: CtlPowerTelemetry = unsafe { std::mem::zeroed() };
        telemetry.size = std::mem::size_of::<CtlPowerTelemetry>() as u32;
        telemetry.version = 1;
        let result =
            unsafe { (self.power_telemetry_get)(self.device_handle, &mut telemetry) };
        if result != CTL_RESULT_SUCCESS {
            return None;
        }
        decode_temperature(&telemetry.gpu_current_temperature)
    }
}

impl Drop for IgclGpu {
    fn drop(&mut self) {
        unsafe {
            if !self.api_handle.is_null() {
                (self.close)(self.api_handle);
                self.api_handle = ptr::null_mut();
            }
            if !self.module.is_null() {
                FreeLibrary(self.module);
                self.module = ptr::null_mut();
            }
        }
    }
}

struct ApiGuard {
    api_handle: *mut c_void,
    close: CtlClose,
}

impl ApiGuard {
    fn disarm(mut self) -> *mut c_void {
        let handle = self.api_handle;
        self.api_handle = ptr::null_mut();
        handle
    }
}

impl Drop for ApiGuard {
    fn drop(&mut self) {
        if !self.api_handle.is_null() {
            unsafe {
                (self.close)(self.api_handle);
            }
        }
    }
}

struct IntegratedDevice {
    handle: usize,
    name: String,
    bdf: Option<PciAddress>,
}

fn is_integrated_graphics(properties: &CtlDeviceAdapterProperties) -> bool {
    properties.device_type == CTL_DEVICE_TYPE_GRAPHICS
        && properties.graphics_adapter_properties & CTL_ADAPTER_PROPERTIES_FLAG_INTEGRATED != 0
}

fn bdf_from_properties(properties: &CtlDeviceAdapterProperties) -> Option<PciAddress> {
    PciAddress::new(
        properties.adapter_bdf.bus,
        properties.adapter_bdf.device,
        properties.adapter_bdf.function,
    )
}

fn choose_integrated(
    devices: &[IntegratedDevice],
    target: Option<PciAddress>,
) -> Option<&IntegratedDevice> {
    if let Some(target) = target {
        if let Some(found) = devices.iter().find(|device| device.bdf == Some(target)) {
            return Some(found);
        }
    }
    devices.first()
}

fn decode_temperature(item: &CtlOcTelemetryItem) -> Option<f32> {
    if item.b_supported == 0 {
        return None;
    }
    let bits = item.value.bits;
    let value = match item.data_type {
        CTL_DATA_TYPE_INT8 => (bits as u8 as i8) as f32,
        CTL_DATA_TYPE_UINT8 => (bits as u8) as f32,
        CTL_DATA_TYPE_INT16 => (bits as u16 as i16) as f32,
        CTL_DATA_TYPE_UINT16 => (bits as u16) as f32,
        CTL_DATA_TYPE_INT32 => (bits as u32 as i32) as f32,
        CTL_DATA_TYPE_UINT32 => (bits as u32) as f32,
        CTL_DATA_TYPE_INT64 => (bits as i64) as f32,
        CTL_DATA_TYPE_UINT64 => bits as f32,
        CTL_DATA_TYPE_FLOAT => f32::from_bits(bits as u32),
        CTL_DATA_TYPE_DOUBLE => f64::from_bits(bits) as f32,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

fn device_name(raw: &[u8]) -> String {
    let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_owned()
}

unsafe fn query_properties(
    get_properties: CtlGetDeviceProperties,
    handle: *mut c_void,
) -> Option<CtlDeviceAdapterProperties> {
    let mut properties = CtlDeviceAdapterProperties::zeroed();
    properties.size = std::mem::size_of::<CtlDeviceAdapterProperties>() as u32;
    properties.version = 2;
    let mut result = get_properties(handle, &mut properties);
    if result == CTL_RESULT_ERROR_INVALID_SIZE {
        // Newer IGCL implementations may expect a larger properties struct.
        // Query through a zeroed 1 KiB aligned scratch buffer and keep the
        // canonical 320-byte prefix.
        let mut scratch = vec![0u64; 128];
        let fields = scratch.as_mut_ptr().cast::<CtlDeviceAdapterProperties>();
        ptr::write(fields, properties);
        (*fields).size = (scratch.len() * std::mem::size_of::<u64>()) as u32;
        (*fields).version = 2;
        result = get_properties(handle, fields);
        if result == CTL_RESULT_SUCCESS {
            properties = ptr::read(fields);
        }
    }
    (result == CTL_RESULT_SUCCESS).then_some(properties)
}

unsafe fn symbol<T: Copy>(module: *mut c_void, name: &'static [u8]) -> Option<T> {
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
    fn canonical_igcl_layouts_match_header_offsets_and_sizes() {
        assert_eq!(size_of::<CtlApplicationId>(), 16);
        assert_eq!(size_of::<CtlInitArgs>(), 36);
        assert_eq!(offset_of!(CtlInitArgs, app_version), 8);
        assert_eq!(offset_of!(CtlInitArgs, flags), 12);
        assert_eq!(offset_of!(CtlInitArgs, supported_version), 16);
        assert_eq!(offset_of!(CtlInitArgs, application_uid), 20);

        assert_eq!(size_of::<CtlFirmwareVersion>(), 24);
        assert_eq!(size_of::<CtlAdapterBdf>(), 3);
        assert_eq!(size_of::<CtlDeviceAdapterProperties>(), 320);
        assert_eq!(offset_of!(CtlDeviceAdapterProperties, device_id), 8);
        assert_eq!(
            offset_of!(CtlDeviceAdapterProperties, graphics_adapter_properties),
            188
        );
        assert_eq!(offset_of!(CtlDeviceAdapterProperties, adapter_bdf), 200);
        assert_eq!(offset_of!(CtlDeviceAdapterProperties, num_xe_cores), 204);
        assert_eq!(offset_of!(CtlDeviceAdapterProperties, reserved), 208);

        assert_eq!(size_of::<CtlOcTelemetryItem>(), 24);
        assert_eq!(offset_of!(CtlOcTelemetryItem, units), 4);
        assert_eq!(offset_of!(CtlOcTelemetryItem, data_type), 8);
        assert_eq!(offset_of!(CtlOcTelemetryItem, value), 16);
        assert_eq!(size_of::<CtlPsuInfo>(), 56);
        assert_eq!(size_of::<CtlPowerTelemetry>(), 1024);
        assert_eq!(offset_of!(CtlPowerTelemetry, gpu_current_temperature), 104);
        assert_eq!(offset_of!(CtlPowerTelemetry, vram_energy_counter), 208);
        assert_eq!(offset_of!(CtlPowerTelemetry, total_card_energy_counter), 384);
        assert_eq!(offset_of!(CtlPowerTelemetry, psu), 408);
        assert_eq!(offset_of!(CtlPowerTelemetry, fan_speed), 688);
        assert_eq!(offset_of!(CtlPowerTelemetry, gpu_vr_temp), 808);
        assert_eq!(offset_of!(CtlPowerTelemetry, vram_write_bandwidth), 1000);
    }

    fn telemetry_item(data_type: u32, bits: u64, supported: bool) -> CtlOcTelemetryItem {
        CtlOcTelemetryItem {
            b_supported: u8::from(supported),
            units: 5,
            data_type,
            value: CtlDataValue { bits },
        }
    }

    #[test]
    fn telemetry_decodes_all_numeric_data_types() {
        let float_bits = f32::to_bits(42.5) as u64;
        let double_bits = 55.25f64.to_bits();
        let cases = [
            (CTL_DATA_TYPE_INT8, (-5i8 as u8) as u64, -5.0),
            (CTL_DATA_TYPE_UINT8, 200, 200.0),
            (CTL_DATA_TYPE_INT16, (-10i16 as u16) as u64, -10.0),
            (CTL_DATA_TYPE_UINT16, 600, 600.0),
            (CTL_DATA_TYPE_INT32, (-20i32 as u32) as u64, -20.0),
            (CTL_DATA_TYPE_UINT32, 64, 64.0),
            (CTL_DATA_TYPE_INT64, (-30i64) as u64, -30.0),
            (CTL_DATA_TYPE_UINT64, 70, 70.0),
            (CTL_DATA_TYPE_FLOAT, float_bits, 42.5),
            (CTL_DATA_TYPE_DOUBLE, double_bits, 55.25),
        ];
        for (data_type, bits, expected) in cases {
            let item = telemetry_item(data_type, bits, true);
            assert_eq!(decode_temperature(&item), Some(expected), "type {data_type}");
        }
    }

    #[test]
    fn telemetry_rejects_unsupported_invalid_or_non_finite_values() {
        let supported_float = f32::to_bits(50.0) as u64;
        assert_eq!(
            decode_temperature(&telemetry_item(CTL_DATA_TYPE_FLOAT, supported_float, false)),
            None
        );
        assert_eq!(
            decode_temperature(&telemetry_item(
                CTL_DATA_TYPE_FLOAT,
                f32::to_bits(f32::NAN) as u64,
                true
            )),
            None
        );
        assert_eq!(
            decode_temperature(&telemetry_item(
                CTL_DATA_TYPE_DOUBLE,
                f64::to_bits(f64::INFINITY),
                true
            )),
            None
        );
        assert_eq!(
            decode_temperature(&telemetry_item(10, 0, true)),
            None,
            "string types carry no scalar temperature"
        );
        assert_eq!(
            decode_temperature(&telemetry_item(0x4800_FFFF, 0, true)),
            None
        );
    }

    #[test]
    fn integrated_graphics_requires_graphics_device_and_integrated_flag() {
        let mut properties = CtlDeviceAdapterProperties::zeroed();
        properties.device_type = CTL_DEVICE_TYPE_GRAPHICS;
        properties.graphics_adapter_properties = CTL_ADAPTER_PROPERTIES_FLAG_INTEGRATED;
        assert!(is_integrated_graphics(&properties));

        properties.graphics_adapter_properties = 0;
        assert!(!is_integrated_graphics(&properties));

        properties.graphics_adapter_properties = CTL_ADAPTER_PROPERTIES_FLAG_INTEGRATED;
        properties.device_type = 2;
        assert!(!is_integrated_graphics(&properties));
    }

    #[test]
    fn integrated_device_selection_prefers_matching_bdf_then_first() {
        let first = IntegratedDevice {
            handle: 0,
            name: "first".to_owned(),
            bdf: Some(PciAddress {
                bus: 0,
                device: 2,
                function: 0,
            }),
        };
        let second = IntegratedDevice {
            handle: 1,
            name: "second".to_owned(),
            bdf: Some(PciAddress {
                bus: 0,
                device: 3,
                function: 0,
            }),
        };
        let devices = [first, second];
        let target = PciAddress {
            bus: 0,
            device: 3,
            function: 0,
        };
        assert_eq!(
            choose_integrated(&devices, Some(target)).map(|device| device.name.as_str()),
            Some("second")
        );
        let unknown = PciAddress {
            bus: 1,
            device: 0,
            function: 0,
        };
        assert_eq!(
            choose_integrated(&devices, Some(unknown)).map(|device| device.name.as_str()),
            Some("first")
        );
        assert_eq!(
            choose_integrated(&devices, None).map(|device| device.name.as_str()),
            Some("first")
        );
        assert!(choose_integrated(&[], None).is_none());
    }
}
