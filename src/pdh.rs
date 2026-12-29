//! Real utilization sources: system-wide CPU load from `GetSystemTimes`
//! deltas, and GPU load from the Windows Performance Data Helper
//! `GPU Engine` counters (vendor-independent; one counter per engine
//! instance, summed). Both degrade to `None` when the source is unavailable.
//!
//! `PdhGetRawCounterValue` is not bound in windows-sys 0.59, so it is
//! resolved manually from `pdh.dll` like the NVAPI binding. `GPU Engine`
//! utilization counters are rate counters: the raw `llValue` is elapsed
//! busy time in 100 ns ticks and `TimeBase` is the elapsed interval, so
//! the percentage is `(raw delta) / (time-base delta) * 100` between two
//! collects (the first collect only establishes the baseline).

use std::ffi::c_void;
use std::ptr;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhEnumObjectItemsW, PdhOpenQueryW,
};

const PERF_DETAIL_ALL: u32 = 0xFFFF_FFFF;
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::Foundation::FreeLibrary;

pub type SystemTimes = (u64, u64, u64);

fn filetime(value: FILETIME) -> u64 {
    ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64
}

pub fn read_system_times() -> Option<SystemTimes> {
    let mut idle = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some((filetime(idle), filetime(kernel), filetime(user)))
}

/// Busy share (kernel + user) over the delta between two `GetSystemTimes`
/// reads, as a percentage. `None` when the interval is zero or the clocks
/// moved backwards. `GetSystemTimes` kernel time includes idle time, so
/// busy time is `(kernel - idle) + user` over `kernel + user`.
pub fn cpu_load_percent(prev: SystemTimes, next: SystemTimes) -> Option<f32> {
    let idle = next.0.saturating_sub(prev.0);
    let kernel = next.1.saturating_sub(prev.1);
    let user = next.2.saturating_sub(prev.2);
    let busy_kernel = kernel.saturating_sub(idle);
    let total = kernel.saturating_add(user);
    if total == 0 || next.0 < prev.0 || next.1 < prev.1 || next.2 < prev.2 {
        return None;
    }
    Some((busy_kernel + user) as f32 / total as f32 * 100.0)
}

// PdhGetRawCounterValue(PDH_HCOUNTER hCounter, LPDWORD lpdwType,
// PPDH_RAW_COUNTER pValue). The raw structure carries CStatus, CbValue,
// the union value (llValue for rate counters) and the TimeBase.
type GetRawCounterValue = unsafe extern "C" fn(isize, *mut u32, *mut RawCounter) -> u32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawCounter {
    c_status: u32,
    reserved: u32,
    cb_value: u32,
    value: u64,
    time_base: u32,
}

#[allow(clippy::manual_c_str_literals)]
fn get_raw_counter_value(module: *mut c_void) -> Option<GetRawCounterValue> {
    let address = unsafe { GetProcAddress(module, b"PdhGetRawCounterValue\0".as_ptr()) };
    if address.is_none() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&address) })
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Parse a buffer of concatenated NUL-terminated UTF-16 strings. The
/// returned count from `PdhEnumObjectItemsW` is a character count, not an
/// instance count, so strings are collected until the zeroed buffer ends.
fn parse_wide_list(buffer: &[u16]) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for i in 0..buffer.len() {
        if buffer[i] == 0 && i > start {
            let text = String::from_utf16_lossy(&buffer[start..i]);
            // Drop junk segments (e.g. a lone NUL) from the trailing buffer.
            if !text.is_empty() && text.chars().all(|c| !c.is_control()) {
                out.push(text);
            }
            start = i + 1;
        }
    }
    out
}

pub struct GpuLoad {
    module: *mut c_void,
    get_raw_counter_value: GetRawCounterValue,
    query: isize,
    counters: Vec<isize>,
    // Previous (raw value, time base) per counter, for rate computation.
    previous: Vec<Option<(u64, u32)>>,
}

impl GpuLoad {
    pub fn new() -> Option<Self> {
        unsafe {
            let module = LoadLibraryExW(
                wide("pdh.dll").as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            let get_raw_counter_value = get_raw_counter_value(module)?;
            let mut query = 0isize;
            if PdhOpenQueryW(ptr::null_mut(), 0, &mut query) != 0 || query == 0 {
                FreeLibrary(module);
                return None;
            }

            let instances = gpu_engine_instances();
            let mut counters = Vec::new();
            for instance in &instances {
                let path = wide(&format!(r"\GPU Engine({instance})\Utilization Percentage"));
                let mut counter = 0isize;
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) == 0 && counter != 0 {
                    counters.push(counter);
                }
            }
            if counters.is_empty() {
                PdhCloseQuery(query);
                FreeLibrary(module);
                return None;
            }
            let previous = vec![None; counters.len()];
            Some(Self {
                module,
                get_raw_counter_value,
                query,
                counters,
                previous,
            })
        }
    }

    /// Summed utilization across all engine instances, clamped to 0..=100.
    /// `None` on the first call (baseline only) or when no counter yields a
    /// valid rate.
    pub fn load(&mut self) -> Option<f32> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut sum = 0.0f32;
            let mut valid = false;
            for (index, counter) in self.counters.iter().enumerate() {
                let mut raw_counter = RawCounter::default();
                let mut counter_type = 0u32;
                let result = (self.get_raw_counter_value)(
                    *counter,
                    &mut counter_type,
                    &mut raw_counter,
                );
                // PDH_CSTATUS_VALID = 0; other statuses mean no data.
                if result == 0 && raw_counter.c_status == 0 {
                    if let Some((prev_raw, prev_base)) = self.previous[index] {
                        let raw_delta = raw_counter.value.wrapping_sub(prev_raw);
                        let base_delta = raw_counter.time_base.wrapping_sub(prev_base);
                        if base_delta != 0 {
                            sum += raw_delta as f32 / base_delta as f32 * 100.0;
                            valid = true;
                        }
                    }
                    self.previous[index] = Some((raw_counter.value, raw_counter.time_base));
                }
            }
            if valid {
                Some(sum.clamp(0.0, 100.0))
            } else {
                None
            }
        }
    }
}

impl Drop for GpuLoad {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
            FreeLibrary(self.module);
        }
    }
}

fn gpu_engine_instances() -> Vec<String> {
    unsafe {
        // Both lists must be allocated; with a NULL counter list the call
        // fails. The returned length can exceed the buffer, so use a large
        // buffer and accept PDH_NO_ITEMS (0x80000002) when data was written.
        let mut counter_buffer = vec![0u16; 65_536];
        let mut counter_len = counter_buffer.len() as u32;
        let mut buffer = vec![0u16; 65_536];
        let mut count = buffer.len() as u32;
        let result = PdhEnumObjectItemsW(
            ptr::null_mut(),
            ptr::null_mut(),
            wide("GPU Engine").as_ptr(),
            counter_buffer.as_mut_ptr(),
            &mut counter_len,
            buffer.as_mut_ptr(),
            &mut count,
            PERF_DETAIL_ALL,
            0,
        );
        if result != 0 && result != 0x8000_0002 {
            return Vec::new();
        }
        let _ = (counter_len, count);
        parse_wide_list(&buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_load_percent_uses_busy_share() {
        // Kernel time includes idle time: idle=90, kernel=95, user=5
        // means 10% busy (5 kernel + 5 user over 100 total).
        assert_eq!(cpu_load_percent((0, 0, 0), (90, 95, 5)), Some(10.0));
        assert_eq!(cpu_load_percent((10, 10, 10), (100, 105, 15)), Some(10.0));
        assert_eq!(cpu_load_percent((0, 0, 0), (100, 100, 0)), Some(0.0));
        assert_eq!(cpu_load_percent((0, 0, 0), (0, 50, 50)), Some(100.0));
        assert_eq!(cpu_load_percent((0, 0, 0), (0, 0, 0)), None);
        assert_eq!(cpu_load_percent((100, 100, 0), (0, 0, 0)), None);
    }

    #[test]
    fn gpu_load_enumerates_on_this_machine() {
        // Degrades gracefully on machines without GPU Engine counters.
        if let Some(mut gpu) = GpuLoad::new() {
            assert!(!gpu.counters.is_empty());
            eprintln!("gpu_load first={:?}", gpu.load());
            std::thread::sleep(std::time::Duration::from_secs(1));
            eprintln!("gpu_load second={:?}", gpu.load());
            std::thread::sleep(std::time::Duration::from_secs(1));
            eprintln!("gpu_load third={:?}", gpu.load());
        }
    }

}
