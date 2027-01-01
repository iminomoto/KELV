//! Minimal direct NVAPI binding (no NVML, no nvml-wrapper dependency).
//!
//! NVAPI exports one public query function; the rest of the API is reached by
//! documented interface IDs. The layouts below mirror the official NVAPI
//! headers: typed, `#[repr(C)]`, and pinned by layout tests.

use std::ffi::{c_void, CStr};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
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
    unsafe extern "C" fn(NvPhysicalGpuHandle, u32, *mut ThermalSettings) -> NvStatus;
type GetFullName = unsafe extern "C" fn(NvPhysicalGpuHandle, *mut i8) -> NvStatus;
type UtilizationCallback = extern "C" fn(NvPhysicalGpuHandle, *mut c_void);
type RegisterUtilization = unsafe extern "C" fn(
    NvPhysicalGpuHandle,
    *mut UtilizationPeriodicCallbackSettingsV1,
) -> NvStatus;

const UTILIZATION_CALLBACK_SETTINGS_VERSION: u32 = 1;
const UTILIZATION_GRAPHICS_DOMAIN: u32 = 0;
/// NVIDIA callbacks are normally requested every 1000 ms. Allow several
/// missed periods before treating the cached reading as unavailable.
const UTILIZATION_STALE_AFTER: Duration = Duration::from_secs(5);
const THERMAL_SETTINGS_VERSION: u32 = 2;

/// `NV_GPU_CLIENT_UTILIZATION_PERIODIC_CALLBACK_SETTINGS_V1` (224 bytes).
/// `pCallbackParam` stays null; only the callback at offset 152 is populated.
///
/// Official layout (NVIDIA `nvapi.h`, `_NV_GPU_CLIENT_UTILIZATION_PERIODIC_CALLBACK_SETTINGS_V1`,
/// `https://github.com/NVIDIA/nvapi/blob/main/nvapi.h`): `version`, then
/// `NV_GPU_CLIENT_PERIODIC_CALLBACK_SETTINGS_SUPER_V1 super` (`pCallbackParam`,
/// `rsvd[64]`, `callbackPeriodms`, `rsvd[64]`), then `callback`, then `rsvd[64]`.
/// The header documents the callback field as: "Callback. Pass in NULL or
/// nullptr to indicate request to unregister." The same header notes
/// `NV_GPU_CLIENT_UTILIZATION_PERIODIC_CALLBACK_SETTINGS_VER1` is
/// `MAKE_NVAPI_VERSION(struct, 1)`, matching `version` above.
#[repr(C)]
struct UtilizationPeriodicCallbackSettingsV1 {
    version: u32,
    _pad0: u32,
    callback_param: *mut c_void,
    reserved0: [u8; 64],
    callback_period_ms: u32,
    _pad1: u32,
    reserved1: [u8; 64],
    callback: Option<UtilizationCallback>,
    reserved2: [u8; 64],
}

impl UtilizationPeriodicCallbackSettingsV1 {
    fn new(callback_period_ms: u32, callback: Option<UtilizationCallback>) -> Self {
        Self {
            version: (size_of::<Self>() as u32) | (UTILIZATION_CALLBACK_SETTINGS_VERSION << 16),
            _pad0: 0,
            callback_param: std::ptr::null_mut(),
            reserved0: [0; 64],
            callback_period_ms,
            _pad1: 0,
            reserved1: [0; 64],
            callback,
            reserved2: [0; 64],
        }
    }
}

/// `NV_GPU_CLIENT_CALLBACK_UTILIZATION_DATA_V1`. The nested super header is
/// 72 bytes (`pCallbackParam` + 64 reserved), followed by `numUtils`,
/// 4 bytes of padding, `timestamp`, 64 reserved bytes, and 4 entries.
#[repr(C)]
#[derive(Clone, Copy)]
struct UtilizationCallbackDataV1 {
    callback_param: *mut c_void,
    reserved0: [u8; 64],
    num_utils: u32,
    _pad0: u32,
    timestamp: u64,
    reserved1: [u8; 64],
    utils: [UtilizationData; 4],
}

/// `NV_GPU_CLIENT_CALLBACK_UTILIZATION_DATA_V1.utils[]` entry (72 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct UtilizationData {
    util_id: u32,
    utilization_percent: u32,
    reserved: [u8; 61],
    _pad: [u8; 3],
}

#[derive(Clone, Copy)]
struct UtilizationSample {
    percent_x100: u32,
    observed_at: Instant,
}

// Latest graphics-domain utilization from the periodic callback. `observed_at`
// is local monotonic time captured when the callback arrives, so a stopped
// callback stream expires instead of reporting a frozen value forever.
static UTIL_LATEST: Mutex<Option<UtilizationSample>> = Mutex::new(None);

fn graphics_utilization_from_data(data: &UtilizationCallbackDataV1) -> Option<u32> {
    let count = (data.num_utils as usize).min(data.utils.len());
    data.utils[..count]
        .iter()
        .find(|util| util.util_id == UTILIZATION_GRAPHICS_DOMAIN)
        .map(|util| util.utilization_percent)
}

extern "C" fn utilization_callback(_handle: NvPhysicalGpuHandle, data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: NVAPI passes a pointer to the aligned V1 utilization data
    // structure for the duration of this callback.
    let data = unsafe { &*(data as *const UtilizationCallbackDataV1) };
    if let Some(percent_x100) = graphics_utilization_from_data(data) {
        record_utilization(percent_x100, Instant::now());
    }
}

fn record_utilization(percent_x100: u32, observed_at: Instant) {
    if let Ok(mut guard) = UTIL_LATEST.lock() {
        *guard = Some(UtilizationSample {
            percent_x100,
            observed_at,
        });
    }
}

fn clear_utilization() {
    if let Ok(mut guard) = UTIL_LATEST.lock() {
        *guard = None;
    }
}

fn utilization_from_sample(sample: Option<UtilizationSample>, now: Instant) -> Option<f32> {
    let sample = sample?;
    let age = now.saturating_duration_since(sample.observed_at);
    (age <= UTILIZATION_STALE_AFTER).then_some(sample.percent_x100 as f32 / 100.0)
}

/// `NV_GPU_THERMAL_SETTINGS_V2.sensor[]` entry (20 bytes). V2 temperature
/// fields are signed `NvS32`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ThermalSensor {
    controller: u32,
    default_min_temp: i32,
    default_max_temp: i32,
    current_temp: i32,
    target: u32,
}

/// `NV_GPU_THERMAL_SETTINGS_V2` (68 bytes).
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
    utilization_registered: AtomicBool,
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
                let register_utilization: Option<RegisterUtilization> =
                    interface(query, 0xADEEAF67);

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
                    utilization_registered: AtomicBool::new(false),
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
    /// driver then pushes samples; `utilization_percent` reads the latest
    /// fresh one. Registration is tracked so `Drop` only unregisters when a
    /// callback was actually requested.
    pub fn register_utilization(&self, period_ms: u32) -> bool {
        let Some(register) = self.register_utilization else {
            return false;
        };
        let mut settings = UtilizationPeriodicCallbackSettingsV1::new(
            period_ms,
            Some(utilization_callback as UtilizationCallback),
        );
        let status = unsafe { register(self.handle, &mut settings) };
        if status == 0 {
            self.utilization_registered.store(true, Ordering::Release);
            true
        } else {
            crate::logging::install(&format!(
                "nvidia: utilization callback registration failed (NVAPI status {status})"
            ));
            false
        }
    }

    pub fn utilization_percent(&self) -> Option<f32> {
        let mut guard = UTIL_LATEST.lock().ok()?;
        let sample = *guard;
        let percent = utilization_from_sample(sample, Instant::now());
        if percent.is_none() && sample.is_some() {
            // Drop the expired reading; the next callback starts a fresh
            // sample instead of keeping a stale value alive.
            *guard = None;
        }
        percent
    }

    pub fn temperature_c(&self) -> Option<f32> {
        // MAKE_NVAPI_VERSION(NV_GPU_THERMAL_SETTINGS_V2, 2).
        let mut settings = ThermalSettings {
            version: (size_of::<ThermalSettings>() as u32) | (THERMAL_SETTINGS_VERSION << 16),
            ..ThermalSettings::default()
        };
        let status = unsafe { (self.get_thermal_settings)(self.handle, 0, &mut settings) };
        let count = settings.count.min(settings.sensors.len() as u32);
        if status == 0 && count > 0 {
            Some(settings.sensors[0].current_temp as f32)
        } else {
            None
        }
    }
}

impl NvApi {
    /// Requests unregistration of the periodic utilization callback, if one
    /// was registered. The official `nvapi.h` docs for
    /// `NV_GPU_CLIENT_UTILIZATION_PERIODIC_CALLBACK_SETTINGS_V1.callback` say:
    /// "Callback. Pass in NULL or nullptr to indicate request to unregister."
    /// The struct is versioned to V1 (`MAKE_NVAPI_VERSION(..., 1)`); the other
    /// fields are the zeroed super block (`pCallbackParam = NULL`, reserved
    /// zero) plus `callbackPeriodms = 0`, which the header leaves unused for an
    /// unregister request. (The older audit name
    /// `NV_UTILIZATION_DROPOUT_STATUS_PARAMS` is not present in current
    /// `nvapi.h`; this V1 settings struct is the current interface, function ID
    /// `0xADEEAF67`, `NvAPI_GPU_ClientRegisterForUtilizationSampleUpdates`.)
    fn unregister_utilization(&self) -> Option<NvStatus> {
        if !self.utilization_registered.load(Ordering::Acquire) {
            return None;
        }
        let status = self.register_utilization.map(|register| {
            let mut settings = UtilizationPeriodicCallbackSettingsV1::new(0, None);
            unsafe { register(self.handle, &mut settings) }
        });
        self.utilization_registered.store(false, Ordering::Release);
        status
    }
}

impl Drop for NvApi {
    fn drop(&mut self) {
        if let Some(status) = self.unregister_utilization() {
            if status != 0 {
                crate::logging::install(&format!(
                    "nvidia: utilization callback unregister failed (NVAPI status {status})"
                ));
            }
        }
        clear_utilization();
        unsafe {
            if let Some(unload) = self.unload {
                unload();
            }
            if !self.module.is_null() {
                FreeLibrary(self.module);
            }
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
    use std::mem::offset_of;

    fn util(util_id: u32, utilization_percent: u32) -> UtilizationData {
        UtilizationData {
            util_id,
            utilization_percent,
            reserved: [0; 61],
            _pad: [0; 3],
        }
    }

    #[test]
    fn utilization_callback_settings_layout_matches_nvapi_v1() {
        assert_eq!(size_of::<UtilizationPeriodicCallbackSettingsV1>(), 224);
        assert_eq!(
            std::mem::align_of::<UtilizationPeriodicCallbackSettingsV1>(),
            std::mem::align_of::<usize>()
        );
        assert_eq!(
            offset_of!(UtilizationPeriodicCallbackSettingsV1, callback_param),
            8
        );
        assert_eq!(
            offset_of!(UtilizationPeriodicCallbackSettingsV1, callback_period_ms),
            80
        );
        assert_eq!(
            offset_of!(UtilizationPeriodicCallbackSettingsV1, callback),
            152
        );

        let registered = UtilizationPeriodicCallbackSettingsV1::new(
            1000,
            Some(utilization_callback as UtilizationCallback),
        );
        assert_eq!(registered.version, 224 | (1 << 16));
        assert_eq!(registered.callback_period_ms, 1000);
        assert!(registered.callback_param.is_null());
        assert!(registered.callback.is_some());

        let unregister = UtilizationPeriodicCallbackSettingsV1::new(0, None);
        assert_eq!(unregister.version, 224 | (1 << 16));
        assert!(unregister.callback_param.is_null());
        assert!(unregister.callback.is_none());
        assert_eq!(unregister.callback_period_ms, 0);
        assert!(unregister.reserved0.iter().all(|&byte| byte == 0));
        assert!(unregister.reserved1.iter().all(|&byte| byte == 0));
        assert!(unregister.reserved2.iter().all(|&byte| byte == 0));
    }

    type RecordingRegister =
        unsafe extern "C" fn(NvPhysicalGpuHandle, *mut UtilizationPeriodicCallbackSettingsV1) -> NvStatus;

    static UNREGISTER_CALLS: Mutex<Vec<(u32, Option<UtilizationCallback>, u32)>> = Mutex::new(Vec::new());

    unsafe extern "C" fn recording_register(
        _handle: NvPhysicalGpuHandle,
        settings: *mut UtilizationPeriodicCallbackSettingsV1,
    ) -> NvStatus {
        let settings = &*settings;
        UNREGISTER_CALLS
            .lock()
            .expect("lock unregister calls")
            .push((
                settings.version,
                settings.callback,
                settings.callback_period_ms,
            ));
        0
    }

    fn fake_api(registered: bool, register: Option<RegisterUtilization>) -> NvApi {
        NvApi {
            module: std::ptr::null_mut(),
            unload: None,
            get_thermal_settings: {
                unsafe extern "C" fn no_thermal(
                    _: NvPhysicalGpuHandle,
                    _: u32,
                    _: *mut ThermalSettings,
                ) -> NvStatus {
                    -1
                }
                no_thermal
            },
            register_utilization: register,
            handle: 1,
            utilization_registered: AtomicBool::new(registered),
            name: "test GPU".to_owned(),
        }
    }

    /// Serializes the fake-API tests below: `Drop` touches process-global
    /// (`UTIL_LATEST`, `UNREGISTER_CALLS`, logging) state.
    static FAKE_API_LOCK: Mutex<()> = Mutex::new(());

    fn fake_api_guard() -> std::sync::MutexGuard<'static, ()> {
        let _hardware = crate::test_support::hardware_lock();
        FAKE_API_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn drop_unregisters_registered_callback_with_v1_null_callback_and_clears_cache() {
        let _guard = fake_api_guard();
        UNREGISTER_CALLS.lock().expect("lock").clear();
        record_utilization(5000, Instant::now());
        assert!(utilization_from_sample(
            *UTIL_LATEST.lock().expect("lock"),
            Instant::now()
        )
        .is_some());

        let api = fake_api(
            true,
            Some(recording_register as RecordingRegister as RegisterUtilization),
        );
        drop(api);

        let calls = UNREGISTER_CALLS.lock().expect("lock").clone();
        assert_eq!(calls.len(), 1, "a registered callback must be unregistered once");
        assert_eq!(calls[0].0, 224 | (1 << 16), "unregister sends the V1 version");
        assert!(calls[0].1.is_none(), "null callback requests unregistration");
        assert_eq!(calls[0].2, 0, "unregister sends no callback period");
        assert!(
            UTIL_LATEST.lock().expect("lock").is_none(),
            "drop must clear the cached utilization of a previous session"
        );
    }

    #[test]
    fn drop_without_registration_does_not_call_the_driver_and_clears_cache() {
        let _guard = fake_api_guard();
        UNREGISTER_CALLS.lock().expect("lock").clear();
        record_utilization(2500, Instant::now());

        let api = fake_api(
            false,
            Some(recording_register as RecordingRegister as RegisterUtilization),
        );
        drop(api);

        assert!(
            UNREGISTER_CALLS.lock().expect("lock").is_empty(),
            "an unregistered API must not send an unregister request"
        );
        assert!(UTIL_LATEST.lock().expect("lock").is_none());
    }

    #[test]
    fn drop_with_registration_but_no_register_symbol_still_clears_state() {
        let _guard = fake_api_guard();
        UNREGISTER_CALLS.lock().expect("lock").clear();
        record_utilization(1000, Instant::now());
        let api = fake_api(true, None);
        drop(api);
        assert!(UNREGISTER_CALLS.lock().expect("lock").is_empty());
        assert!(UTIL_LATEST.lock().expect("lock").is_none());
    }

    #[test]
    fn callback_data_layout_matches_nvapi_v1() {
        assert_eq!(size_of::<UtilizationData>(), 72);
        assert_eq!(offset_of!(UtilizationData, util_id), 0);
        assert_eq!(offset_of!(UtilizationData, utilization_percent), 4);
        assert_eq!(size_of::<UtilizationCallbackDataV1>(), 440);
        assert_eq!(offset_of!(UtilizationCallbackDataV1, num_utils), 72);
        assert_eq!(offset_of!(UtilizationCallbackDataV1, timestamp), 80);
        assert_eq!(offset_of!(UtilizationCallbackDataV1, utils), 152);
    }

    fn callback_data(
        num_utils: u32,
        utils: [UtilizationData; 4],
    ) -> UtilizationCallbackDataV1 {
        UtilizationCallbackDataV1 {
            callback_param: std::ptr::null_mut(),
            reserved0: [0; 64],
            num_utils,
            _pad0: 0,
            timestamp: 123_456,
            reserved1: [0; 64],
            utils,
        }
    }

    #[test]
    fn utilization_callback_data_selects_graphics_domain_within_count() {
        let data = callback_data(
            1,
            [
                util(UTILIZATION_GRAPHICS_DOMAIN, 4250),
                util(1, 9900),
                util(2, 100),
                util(3, 200),
            ],
        );
        assert_eq!(graphics_utilization_from_data(&data), Some(4250));

        let no_entries = callback_data(0, data.utils);
        assert_eq!(graphics_utilization_from_data(&no_entries), None);

        let other_first = callback_data(
            2,
            [
                util(1, 9900),
                util(UTILIZATION_GRAPHICS_DOMAIN, 150),
                util(2, 100),
                util(3, 200),
            ],
        );
        assert_eq!(graphics_utilization_from_data(&other_first), Some(150));

        // An out-of-range count is clamped to the official four entries.
        let oversized_count = callback_data(
            99,
            [
                util(1, 9900),
                util(2, 100),
                util(3, 200),
                util(UTILIZATION_GRAPHICS_DOMAIN, 5000),
            ],
        );
        assert_eq!(
            graphics_utilization_from_data(&oversized_count),
            Some(5000)
        );
    }

    #[test]
    fn utilization_samples_expire_after_the_staleness_window() {
        let start = Instant::now();
        let sample = Some(UtilizationSample {
            percent_x100: 4250,
            observed_at: start,
        });
        assert_eq!(utilization_from_sample(sample, start), Some(42.5));
        assert_eq!(
            utilization_from_sample(sample, start + UTILIZATION_STALE_AFTER),
            Some(42.5)
        );
        assert_eq!(
            utilization_from_sample(
                sample,
                start + UTILIZATION_STALE_AFTER + Duration::from_millis(1)
            ),
            None
        );
        assert_eq!(utilization_from_sample(None, start), None);
    }

    #[test]
    fn thermal_settings_layout_matches_nvapi_v2() {
        assert_eq!(size_of::<ThermalSensor>(), 20);
        assert_eq!(offset_of!(ThermalSensor, controller), 0);
        assert_eq!(offset_of!(ThermalSensor, default_min_temp), 4);
        assert_eq!(offset_of!(ThermalSensor, default_max_temp), 8);
        assert_eq!(offset_of!(ThermalSensor, current_temp), 12);
        assert_eq!(offset_of!(ThermalSensor, target), 16);
        assert_eq!(size_of::<ThermalSettings>(), 68);
        assert_eq!(offset_of!(ThermalSettings, count), 4);
        assert_eq!(offset_of!(ThermalSettings, sensors), 8);

        let mut settings = ThermalSettings {
            version: (size_of::<ThermalSettings>() as u32) | (THERMAL_SETTINGS_VERSION << 16),
            count: 1,
            ..ThermalSettings::default()
        };
        settings.sensors[0].current_temp = -5;
        assert_eq!(settings.version, 68 | (2 << 16));
        assert_eq!(settings.sensors[0].current_temp, -5);
    }

    #[test]
    #[ignore = "requires live NVIDIA GPU"]
    fn utilization_callback_reports_live_values() {
        let _hardware = crate::test_support::hardware_lock();
        let api = NvApi::load().expect("NVIDIA GPU and nvapi64.dll required");
        assert!(
            api.register_utilization(1000),
            "periodic utilization callback registration failed"
        );
        let first = api.utilization_percent();
        std::thread::sleep(std::time::Duration::from_secs(3));
        let second = api.utilization_percent();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let third = api.utilization_percent();
        for (label, value) in [("first", first), ("second", second), ("third", third)] {
            if let Some(percent) = value {
                assert!(
                    (0.0..=100.0).contains(&percent),
                    "{label} utilization out of range: {percent}"
                );
            }
        }
        assert!(
            second.is_some() && third.is_some(),
            "no fresh utilization samples after registration"
        );
    }
}
