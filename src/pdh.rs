//! Real utilization sources: system-wide CPU load from `GetSystemTimes`
//! deltas, and GPU load from the Windows Performance Data Helper
//! `GPU Engine` counters (vendor-independent; one counter per engine
//! instance, summed). Both degrade to `None` when the source is unavailable.
//!
//! `PdhGetRawCounterValue` uses the official `PDH_RAW_COUNTER` binding from
//! windows-sys. `GPU Engine` utilization counters are rate counters: the raw
//! `FirstValue` is elapsed busy time in 100 ns ticks and `SecondValue` is the
//! elapsed interval, so the percentage is `(FirstValue delta) /
//! (SecondValue delta) * 100` between two collects (the first collect only
//! establishes the baseline).

use std::ptr;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhEnumObjectItemsW,
    PdhGetRawCounterValue, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA,
    PDH_RAW_COUNTER,
};
use windows_sys::Win32::System::Threading::GetSystemTimes;

const PERF_DETAIL_ALL: u32 = 0xFFFF_FFFF;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CounterSample {
    first_value: i64,
    second_value: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CounterBaseline {
    first_value: i64,
    second_value: i64,
}

fn valid_counter_status(status: u32) -> bool {
    matches!(status, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
}

/// Updates one counter's baseline and returns its utilization contribution
/// when a complete delta can be computed. Invalid status, non-positive
/// timestamps, zero/backwards intervals, and reset values return `None` and
/// clear the baseline so the next valid sample re-baselines instead of reusing
/// a corrupt interval.
fn update_counter(
    baseline: &mut Option<CounterBaseline>,
    status: u32,
    current: CounterSample,
) -> Option<f32> {
    if !valid_counter_status(status) || current.second_value <= 0 {
        *baseline = None;
        return None;
    }
    let Some(previous) = *baseline else {
        *baseline = Some(CounterBaseline {
            first_value: current.first_value,
            second_value: current.second_value,
        });
        return None;
    };
    if current.second_value <= previous.second_value || current.first_value < previous.first_value
    {
        *baseline = None;
        return None;
    }
    let Some(time_delta) = current.second_value.checked_sub(previous.second_value) else {
        *baseline = None;
        return None;
    };
    let Some(value_delta) = current.first_value.checked_sub(previous.first_value) else {
        *baseline = None;
        return None;
    };
    if time_delta <= 0 || value_delta < 0 {
        *baseline = None;
        return None;
    }
    let percent = (value_delta as f64 / time_delta as f64) * 100.0;
    let contribution = percent as f32;
    if !contribution.is_finite() {
        *baseline = None;
        return None;
    }
    *baseline = Some(CounterBaseline {
        first_value: current.first_value,
        second_value: current.second_value,
    });
    Some(contribution)
}

fn empty_raw_counter() -> PDH_RAW_COUNTER {
    PDH_RAW_COUNTER {
        CStatus: 0,
        TimeStamp: FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        FirstValue: 0,
        SecondValue: 0,
        MultiCount: 0,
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
    query: isize,
    counters: Vec<isize>,
    // Previous (FirstValue, SecondValue) per counter, for rate computation.
    previous: Vec<Option<CounterBaseline>>,
}

impl GpuLoad {
    pub fn new() -> Option<Self> {
        unsafe {
            let mut query = 0isize;
            if PdhOpenQueryW(ptr::null_mut(), 0, &mut query) != 0 || query == 0 {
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
                return None;
            }
            let previous = vec![None; counters.len()];
            Some(Self {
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
                self.previous.fill(None);
                return None;
            }
            let mut sum = 0.0f64;
            let mut valid = false;
            for (index, counter) in self.counters.iter().enumerate() {
                let mut raw_counter = empty_raw_counter();
                let mut counter_type = 0u32;
                let result =
                    PdhGetRawCounterValue(*counter, &mut counter_type, &mut raw_counter);
                let contribution = if result == 0 {
                    update_counter(
                        &mut self.previous[index],
                        raw_counter.CStatus,
                        CounterSample {
                            first_value: raw_counter.FirstValue,
                            second_value: raw_counter.SecondValue,
                        },
                    )
                } else {
                    // A failed read cannot be used as a baseline.
                    self.previous[index] = None;
                    None
                };
                if let Some(percent) = contribution {
                    sum += percent as f64;
                    valid = true;
                }
            }
            if valid {
                Some(sum.clamp(0.0, 100.0) as f32)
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

    fn step(
        baseline: &mut Option<CounterBaseline>,
        status: u32,
        first_value: i64,
        second_value: i64,
    ) -> Option<f32> {
        update_counter(
            baseline,
            status,
            CounterSample {
                first_value,
                second_value,
            },
        )
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn raw_counter_abi_matches_official_pdh_layout() {
        assert_eq!(std::mem::size_of::<PDH_RAW_COUNTER>(), 40);
        assert_eq!(std::mem::offset_of!(PDH_RAW_COUNTER, CStatus), 0);
        assert_eq!(std::mem::offset_of!(PDH_RAW_COUNTER, FirstValue), 16);
        assert_eq!(std::mem::offset_of!(PDH_RAW_COUNTER, SecondValue), 24);
    }

    #[test]
    fn first_sample_is_baseline_only_and_unchanged_values_report_zero() {
        let mut baseline = None;
        assert_eq!(
            step(&mut baseline, PDH_CSTATUS_VALID_DATA, 1_000, 10_000),
            None
        );
        assert_eq!(
            baseline,
            Some(CounterBaseline {
                first_value: 1_000,
                second_value: 10_000,
            })
        );
        assert_eq!(
            step(&mut baseline, PDH_CSTATUS_VALID_DATA, 1_000, 20_000),
            Some(0.0)
        );
        assert_eq!(
            baseline,
            Some(CounterBaseline {
                first_value: 1_000,
                second_value: 20_000,
            })
        );
    }

    #[test]
    fn valid_deltas_use_full_64_bit_values() {
        // SecondValue beyond 32 bits must not be truncated; the delta is
        // 500 / 10,000 * 100 = 5%.
        let base = 0x1_0000_0000i64;
        let mut baseline = Some(CounterBaseline {
            first_value: 1_000,
            second_value: base,
        });
        let percent = step(&mut baseline, PDH_CSTATUS_VALID_DATA, 1_500, base + 10_000)
            .expect("valid delta");
        assert_close(percent, 5.0);

        // Crossing the 32-bit boundary also keeps the true 64-bit interval.
        let base = 0xFFFF_FF00i64;
        let mut baseline = Some(CounterBaseline {
            first_value: 1_000,
            second_value: base,
        });
        let percent = step(&mut baseline, PDH_CSTATUS_VALID_DATA, 1_500, base + 10_000)
            .expect("valid delta across 32-bit boundary");
        assert_close(percent, 5.0);

        // Large 64-bit values still produce a finite result.
        let base = 10_000_000_000_000i64;
        let base_first = 1_000_000_000_000i64;
        let mut baseline = Some(CounterBaseline {
            first_value: base_first,
            second_value: base,
        });
        let percent = step(
            &mut baseline,
            PDH_CSTATUS_NEW_DATA,
            base_first + 2_500_000,
            base + 25_000_000,
        )
        .expect("valid large delta");
        assert_close(percent, 10.0);
        assert!(percent.is_finite());
    }

    #[test]
    fn zero_or_missing_denominator_is_rejected_and_resets_baseline() {
        // Zero denominator after a non-zero baseline.
        let mut baseline = Some(CounterBaseline {
            first_value: 100,
            second_value: 10_000,
        });
        assert_eq!(step(&mut baseline, PDH_CSTATUS_VALID_DATA, 200, 10_000), None);
        assert_eq!(baseline, None);

        // Current time value of zero is also an invalid denominator/sample.
        let mut baseline = Some(CounterBaseline {
            first_value: 100,
            second_value: 10_000,
        });
        assert_eq!(step(&mut baseline, PDH_CSTATUS_VALID_DATA, 200, 0), None);
        assert_eq!(baseline, None);

        // A zero baseline followed by zero stays unavailable and baseline-free.
        let mut zero = None;
        assert_eq!(step(&mut zero, PDH_CSTATUS_VALID_DATA, 0, 0), None);
        assert_eq!(zero, None);
        assert_eq!(step(&mut zero, PDH_CSTATUS_VALID_DATA, 0, 0), None);

        // The next valid sample only re-establishes the baseline; it must not
        // compute a delta against the rejected sample.
        assert_eq!(step(&mut baseline, PDH_CSTATUS_VALID_DATA, 300, 20_000), None);
        assert_eq!(
            baseline,
            Some(CounterBaseline {
                first_value: 300,
                second_value: 20_000,
            })
        );
    }

    #[test]
    fn backwards_or_reset_values_are_rejected_and_reset_baseline() {
        // Time moves backwards.
        let mut baseline = Some(CounterBaseline {
            first_value: 100,
            second_value: 10_000,
        });
        assert_eq!(step(&mut baseline, PDH_CSTATUS_VALID_DATA, 200, 9_999), None);
        assert_eq!(baseline, None);

        // FirstValue resets while time advances.
        let mut baseline = Some(CounterBaseline {
            first_value: 1_000,
            second_value: 10_000,
        });
        assert_eq!(
            step(&mut baseline, PDH_CSTATUS_VALID_DATA, 999, 20_000),
            None
        );
        assert_eq!(baseline, None);

        // Checked subtraction overflow from extreme values returns None
        // without panicking or fabricating a rate.
        let mut baseline = Some(CounterBaseline {
            first_value: i64::MIN,
            second_value: 1,
        });
        assert_eq!(step(&mut baseline, PDH_CSTATUS_VALID_DATA, i64::MAX, 2), None);
        assert_eq!(baseline, None);
    }

    #[test]
    fn new_data_status_is_accepted_and_error_status_resets_baseline() {
        let mut baseline = None;
        assert_eq!(
            step(&mut baseline, PDH_CSTATUS_NEW_DATA, 100, 1_000),
            None
        );
        let percent = step(&mut baseline, PDH_CSTATUS_NEW_DATA, 150, 1_500)
            .expect("CStatus 1 is valid data");
        assert_close(percent, 10.0);

        // PDH_CSTATUS_NO_INSTANCE and other error statuses are rejected even
        // when PdhGetRawCounterValue itself returned success.
        let mut baseline = Some(CounterBaseline {
            first_value: 150,
            second_value: 1_500,
        });
        assert_eq!(step(&mut baseline, 0xC000_0BC6, 200, 2_500), None);
        assert_eq!(baseline, None);

        let mut baseline = Some(CounterBaseline {
            first_value: 150,
            second_value: 1_500,
        });
        assert_eq!(step(&mut baseline, 99, 200, 2_500), None);
        assert_eq!(baseline, None);
    }

    #[test]
    #[ignore = "requires live GPU/PDH hardware"]
    fn gpu_load_enumerates_on_this_machine() {
        let _hardware = crate::test_support::hardware_lock();
        // Degrades gracefully on machines without GPU Engine counters.
        let Some(mut gpu) = GpuLoad::new() else {
            return;
        };
        assert!(!gpu.counters.is_empty());
        assert_eq!(gpu.load(), None, "first collect must only establish the baseline");
        std::thread::sleep(std::time::Duration::from_secs(1));
        let second = gpu.load();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let third = gpu.load();
        for (label, value) in [("second", second), ("third", third)] {
            if let Some(percent) = value {
                assert!(
                    (0.0..=100.0).contains(&percent),
                    "{label} GPU load out of range: {percent}"
                );
            }
        }
        assert!(
            second.is_some() || third.is_some(),
            "GPU Engine counters never produced a utilization delta"
        );
    }

}
