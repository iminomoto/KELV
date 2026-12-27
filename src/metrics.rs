//! Tiny process-measurement helpers for the benchmark; no external crates.

use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, FILETIME};
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

pub fn memory_mib() -> (f64, f64) {
    unsafe {
        let process = GetCurrentProcess();
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(
            process,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            counters.cb,
        ) == 0
        {
            return (0.0, 0.0);
        }
        (
            counters.WorkingSetSize as f64 / 1_048_576.0,
            counters.PrivateUsage as f64 / 1_048_576.0,
        )
    }
}

pub fn cpu_time() -> Duration {
    unsafe {
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        );
        if ok == 0 {
            if std::env::var_os("KELV_DEBUG").is_some() {
                eprintln!("GetProcessTimes failed: {}", GetLastError());
            }
            return Duration::ZERO;
        }
        if std::env::var_os("KELV_DEBUG").is_some() {
            eprintln!(
                "process times: kernel={} user={}",
                filetime(kernel),
                filetime(user)
            );
        }
        Duration::from_nanos((filetime(kernel) + filetime(user)) * 100)
    }
}

fn filetime(value: FILETIME) -> u64 {
    ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64
}
