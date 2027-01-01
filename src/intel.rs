//! Intel Family 6 package temperature through the signed PawnIO `IntelMSR.bin`
//! module (`ioctl_read_msr`).
//!
//! Decoding follows LibreHardwareMonitor's `IntelCpu` path: read
//! `IA32_TEMPERATURE_TARGET` (0x1A2) once at load for TjMax, then read
//! `IA32_PACKAGE_THERM_STATUS` (0x1B1) and fall back to `IA32_THERM_STATUS`
//! (0x19C). A reading is valid only when bit 31 is set; temperature is
//! `TjMax - ((eax >> 16) & 0x7F)` with a 1°C slope.

use crate::cpu::{CpuIdentity, CpuKind};
use crate::pawnio::{CpuModule, PawnIo};

pub const IA32_TEMPERATURE_TARGET: u32 = 0x1A2;
pub const IA32_PACKAGE_THERM_STATUS: u32 = 0x1B1;
pub const IA32_THERM_STATUS: u32 = 0x19C;

const DEFAULT_TJ_MAX: f32 = 100.0;
const THERM_STATUS_VALID: u32 = 0x8000_0000;
const THERM_STATUS_DELTA_MASK: u32 = 0x007F_0000;

pub struct IntelCpu {
    driver: PawnIo,
    name: String,
    family: u8,
    model: u8,
    tj_max: f32,
}

impl IntelCpu {
    pub fn load(identity: &CpuIdentity, allow_install: bool) -> Result<Self, String> {
        if identity.vendor != "GenuineIntel" {
            return Err(format!("{} is not an Intel CPU", identity.vendor));
        }
        if identity.kind() != CpuKind::Intel {
            return Err(format!(
                "Intel family 0x{:02X} is not supported by the MSR temperature path",
                identity.family
            ));
        }

        let driver = PawnIo::open_cpu(CpuModule::IntelMsr, allow_install)?;
        let tj_max = tj_max_from_msr(driver.read_msr(IA32_TEMPERATURE_TARGET));
        Ok(Self {
            driver,
            name: identity.name.clone(),
            family: identity.family,
            model: identity.model,
            tj_max,
        })
    }

    pub fn temperature_c(&self) -> Option<f32> {
        self.raw_temperature()
            .map(|(_, _, temperature)| temperature)
    }

    /// MSR address, raw 64-bit MSR value, and converted temperature, for
    /// diagnostics and cross-checking.
    pub fn raw_temperature(&self) -> Option<(u32, u64, f32)> {
        temperature_with(self.tj_max, |msr| self.driver.read_msr(msr))
    }

    pub fn description(&self) -> String {
        format!(
            "{} (Intel family 0x{:02X}, model 0x{:02X})",
            self.name, self.family, self.model
        )
    }

    pub fn driver_label(&self) -> String {
        format!("{} (IntelMSR)", self.driver.version_label())
    }
}

/// `IA32_TEMPERATURE_TARGET` bits 23:16 hold TjMax; a failed read or a zero
/// field falls back to 100°C, matching LibreHardwareMonitor. Some firmware
/// leaves the MSR readable but zeroed, which would otherwise turn the
/// digital delta into large negative temperatures.
fn tj_max_from_msr(value: Option<u64>) -> f32 {
    let tj_max = value.map_or(0, |raw| (raw as u32 >> 16) & 0xFF);
    if tj_max == 0 {
        DEFAULT_TJ_MAX
    } else {
        tj_max as f32
    }
}

fn decode_therm_status(raw: u64, tj_max: f32) -> Option<f32> {
    let eax = raw as u32;
    if eax & THERM_STATUS_VALID == 0 {
        return None;
    }
    let delta = (eax & THERM_STATUS_DELTA_MASK) >> 16;
    let temperature = tj_max - delta as f32;
    temperature.is_finite().then_some(temperature)
}

/// Package-to-core read path with an injectable MSR reader so the fallback
/// can be exercised without a driver.
fn temperature_with<F>(tj_max: f32, mut read_msr: F) -> Option<(u32, u64, f32)>
where
    F: FnMut(u32) -> Option<u64>,
{
    if let Some(raw) = read_msr(IA32_PACKAGE_THERM_STATUS) {
        if let Some(temperature) = decode_therm_status(raw, tj_max) {
            return Some((IA32_PACKAGE_THERM_STATUS, raw, temperature));
        }
    }
    let raw = read_msr(IA32_THERM_STATUS)?;
    decode_therm_status(raw, tj_max).map(|temperature| (IA32_THERM_STATUS, raw, temperature))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tj_max_decodes_bits_23_16_and_falls_back_on_zero_or_read_failure() {
        assert_eq!(tj_max_from_msr(Some(0x0064_0000)), 100.0);
        assert_eq!(tj_max_from_msr(Some(0x006E_FFFF)), 110.0);
        assert_eq!(tj_max_from_msr(Some(0)), 100.0);
        assert_eq!(tj_max_from_msr(Some(0x0000_FFFF)), 100.0);
        assert_eq!(tj_max_from_msr(None), 100.0);
    }

    #[test]
    fn decoded_msr_values_match_real_world_readings() {
        // Typical desktop TjMax (100°C), captured package status at moderate
        // load (delta 50°C, thermal status flag set) and near TCC (delta 8°C).
        let tj_max = tj_max_from_msr(Some(0x0000_0000_0064_0000));
        assert_eq!(tj_max, 100.0);
        assert_eq!(
            temperature_with(tj_max, |msr| match msr {
                IA32_PACKAGE_THERM_STATUS => Some(0x8032_0001),
                _ => None,
            }),
            Some((IA32_PACKAGE_THERM_STATUS, 0x8032_0001, 50.0))
        );
        assert_eq!(
            decode_therm_status(0x8008_0000, tj_max),
            Some(92.0)
        );
        // Mobile-style TjMax (105°C) with a high-temperature package reading.
        let mobile_tj_max = tj_max_from_msr(Some(0x0069_0000));
        assert_eq!(mobile_tj_max, 105.0);
        assert_eq!(decode_therm_status(0x800F_0000, mobile_tj_max), Some(90.0));
    }

    #[test]
    fn zero_tj_max_msr_never_produces_negative_temperature() {
        // Firmware that leaves IA32_TEMPERATURE_TARGET readable but zeroed
        // must use the 100°C default rather than decoding 0 - delta.
        let tj_max = tj_max_from_msr(Some(0));
        assert_eq!(tj_max, 100.0);
        let result = temperature_with(tj_max, |msr| match msr {
            IA32_PACKAGE_THERM_STATUS => Some(0x8032_0000),
            _ => None,
        });
        assert_eq!(
            result,
            Some((IA32_PACKAGE_THERM_STATUS, 0x8032_0000, 50.0))
        );
        let temperature = result.expect("valid reading").2;
        assert!(temperature >= 0.0);
    }

    #[test]
    fn therm_status_requires_valid_bit_and_uses_delta_from_tj_max() {
        // Valid bit + delta 50 -> 100 - 50 = 50°C.
        assert_eq!(decode_therm_status(0x8032_0000, 100.0), Some(50.0));
        // Valid bit + delta 0 -> TjMax.
        assert_eq!(decode_therm_status(0x8000_0000, 105.0), Some(105.0));
        // Valid bit + max 7-bit delta.
        assert_eq!(decode_therm_status(0x807F_0000, 100.0), Some(-27.0));
        // Low 16 bits (other status flags) do not affect the reading.
        assert_eq!(decode_therm_status(0x8014_FFFF, 100.0), Some(80.0));
        // Missing valid bit is rejected even when the delta looks plausible.
        assert_eq!(decode_therm_status(0x0014_0000, 100.0), None);
        // High 32 bits from a 64-bit MSR read are ignored.
        assert_eq!(
            decode_therm_status(0xDEAD_BEEF_8014_0000, 100.0),
            Some(80.0)
        );
    }

    #[test]
    fn package_reading_is_preferred_when_valid() {
        let mut requested = Vec::new();
        let result = temperature_with(100.0, |msr| {
            requested.push(msr);
            match msr {
                IA32_PACKAGE_THERM_STATUS => Some(0x8032_0000),
                IA32_THERM_STATUS => Some(0x8014_0000),
                _ => None,
            }
        });
        assert_eq!(
            result,
            Some((IA32_PACKAGE_THERM_STATUS, 0x8032_0000, 50.0))
        );
        assert_eq!(requested, vec![IA32_PACKAGE_THERM_STATUS]);
    }

    #[test]
    fn package_failure_falls_back_to_core_therm_status() {
        let mut requested = Vec::new();
        let result = temperature_with(110.0, |msr| {
            requested.push(msr);
            match msr {
                IA32_THERM_STATUS => Some(0x8014_0000),
                _ => None,
            }
        });
        assert_eq!(result, Some((IA32_THERM_STATUS, 0x8014_0000, 90.0)));
        assert_eq!(
            requested,
            vec![IA32_PACKAGE_THERM_STATUS, IA32_THERM_STATUS]
        );
    }

    #[test]
    fn invalid_package_reading_falls_back_to_core_therm_status() {
        let result = temperature_with(100.0, |msr| match msr {
            IA32_PACKAGE_THERM_STATUS => Some(0x0014_0000),
            IA32_THERM_STATUS => Some(0x801E_0000),
            _ => None,
        });
        assert_eq!(result, Some((IA32_THERM_STATUS, 0x801E_0000, 70.0)));
    }

    #[test]
    fn invalid_or_unreadable_statuses_return_none() {
        let invalid = temperature_with(100.0, |msr| match msr {
            IA32_PACKAGE_THERM_STATUS => Some(0x0014_0000),
            IA32_THERM_STATUS => Some(0x0000_0000),
            _ => None,
        });
        assert_eq!(invalid, None);

        let mut requested = Vec::new();
        let unreadable = temperature_with(100.0, |msr| {
            requested.push(msr);
            None
        });
        assert_eq!(unreadable, None);
        assert_eq!(
            requested,
            vec![IA32_PACKAGE_THERM_STATUS, IA32_THERM_STATUS]
        );
    }
}
