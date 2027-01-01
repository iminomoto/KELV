//! AMD Family 17h/19h/1Ah package temperature through the SMN PCI mailbox.
//!
//! Register offsets and conversion follow LibreHardwareMonitor's Amd17Cpu path:
//! read SMN `0x59800` via PawnIO (`AMDFamily17.bin` `ioctl_read_smn`), then
//! convert `CUR_TEMP[31:21]` in units of 0.125°C with the documented range/TJ
//! offsets.

use crate::cpu::{CpuIdentity, CpuKind};
use crate::pawnio::{CpuModule, PawnIo};

const THM_TCON_CUR_TMP: u32 = 0x0005_9800;
const TEMP_RANGE_SEL_MASK: u32 = 0x0008_0000;
const TEMP_TJ_SEL_MASK: u32 = 0x0003_0000;

pub struct AmdCpu {
    driver: PawnIo,
    name: String,
    family: u8,
    model: u8,
}

impl AmdCpu {
    pub fn load(identity: &CpuIdentity, allow_install: bool) -> Result<Self, String> {
        if identity.vendor != "AuthenticAMD" {
            return Err(format!("{} is not an AMD CPU", identity.vendor));
        }
        if identity.kind() != CpuKind::Amd {
            return Err(format!(
                "AMD family 0x{:02X} is not supported by the SMN temperature path",
                identity.family
            ));
        }

        let driver = PawnIo::open_cpu(CpuModule::AmdFamily17, allow_install)?;
        Ok(Self {
            driver,
            name: identity.name.clone(),
            family: identity.family,
            model: identity.model,
        })
    }

    pub fn temperature_c(&self) -> Option<f32> {
        self.raw_temperature().map(|(_, temperature)| temperature)
    }

    /// Raw register plus converted value, for diagnostics and cross-checking.
    pub fn raw_temperature(&self) -> Option<(u32, f32)> {
        let raw = self.driver.read_smn(THM_TCON_CUR_TMP)?;
        decode_temperature(raw, self.family, self.model, &self.name).map(|temperature| {
            (raw, temperature)
        })
    }

    pub fn description(&self) -> String {
        format!(
            "{} (AMD family 0x{:02X}, model 0x{:02X})",
            self.name, self.family, self.model
        )
    }

    pub fn driver_label(&self) -> String {
        format!("{} (AMDFamily17)", self.driver.version_label())
    }
}

/// Convert a raw SMN `THM_TCON_CUR_TMP` register value into Tdie. Kept pure
/// so captured register values can be exercised without opening a driver.
fn decode_temperature(raw: u32, family: u8, model: u8, name: &str) -> Option<f32> {
    let current = raw >> 21;
    if current == 0 || raw == u32::MAX {
        return None;
    }

    let mut temperature = current as f32 * 0.125;
    let range_offset =
        raw & TEMP_RANGE_SEL_MASK != 0 || raw & TEMP_TJ_SEL_MASK == TEMP_TJ_SEL_MASK;
    if range_offset {
        temperature -= 49.0;
    }

    // The package reading is Tctl/Tdie on this class of CPUs. Only the
    // documented family/model-specific Tdie adjustments are relevant here.
    temperature += model_offset(family, model, name);
    temperature.is_finite().then_some(temperature)
}

/// Tctl-to-Tdie offsets from Linux `k10temp`, gated to family 0x17 Zen/Zen+
/// models. Exact SKU token matching plus the family/model check prevents a
/// future processor whose name merely contains an old SKU substring from
/// receiving an unintended offset.
fn model_offset(family: u8, model: u8, name: &str) -> f32 {
    if family != 0x17 {
        return 0.0;
    }
    let tokens: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let has_sku = |sku: &str| tokens.iter().any(|token| token.eq_ignore_ascii_case(sku));
    match model {
        // Zen (Summit Ridge / Whitehaven). The -20°C consumers are the
        // 1600X/1700X/1800X; Threadripper 19xx uses -27°C.
        0x01 => {
            if has_sku("1600X") || has_sku("1700X") || has_sku("1800X") {
                -20.0
            } else if threadripper_sku(&tokens, "19") {
                -27.0
            } else {
                0.0
            }
        }
        // Zen+ (Pinnacle Ridge / Colfax). 2700X uses -10°C; Threadripper
        // 29xx uses -27°C.
        0x08 => {
            if has_sku("2700X") {
                -10.0
            } else if threadripper_sku(&tokens, "29") {
                -27.0
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

/// Matches a Threadripper model-number token such as `1950X`, `2920X`, or
/// `2990WX` without matching longer/later SKUs that merely start with `19`/`29`.
fn threadripper_sku(tokens: &[&str], prefix: &str) -> bool {
    let Some(index) = tokens
        .iter()
        .position(|token| token.eq_ignore_ascii_case("Threadripper"))
    else {
        return false;
    };
    tokens[index + 1..].iter().any(|token| {
        let Some(stem) = token.strip_suffix('X').or_else(|| token.strip_suffix('x')) else {
            return false;
        };
        let digits = stem.strip_suffix('W').or_else(|| stem.strip_suffix('w')).unwrap_or(stem);
        digits.len() == 4
            && digits.starts_with(prefix)
            && digits.chars().all(|c| c.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_offsets_match_documented_exceptions() {
        assert_eq!(
            model_offset(0x17, 0x01, "AMD Ryzen 7 2700X Eight-Core Processor"),
            0.0
        );
        assert_eq!(model_offset(0x17, 0x08, "AMD Ryzen 7 2700X"), -10.0);
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 7 1800X"), -20.0);
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 5 1600X"), -20.0);
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 7 1700X"), -20.0);
        assert_eq!(
            model_offset(0x17, 0x01, "AMD Ryzen Threadripper 1950X 16-Core Processor"),
            -27.0
        );
        assert_eq!(
            model_offset(0x17, 0x01, "AMD Ryzen Threadripper 1920X 12-Core Processor"),
            -27.0
        );
        assert_eq!(
            model_offset(0x17, 0x08, "AMD Ryzen Threadripper 2990WX 32-Core Processor"),
            -27.0
        );
        assert_eq!(
            model_offset(0x17, 0x08, "AMD Ryzen Threadripper 2920X 12-Core Processor"),
            -27.0
        );
        assert_eq!(model_offset(0x1A, 0x44, "AMD Ryzen 7 9700X 8-Core Processor"), 0.0);
    }

    #[test]
    fn model_offsets_ignore_wrong_family_model_and_future_skus() {
        // Matching names only receive an offset on their documented
        // family/model; future families keep the reported Tctl/Tdie value.
        assert_eq!(model_offset(0x19, 0x01, "AMD Ryzen 7 1800X"), 0.0);
        assert_eq!(model_offset(0x1A, 0x01, "AMD Ryzen 7 2700X"), 0.0);
        assert_eq!(model_offset(0x17, 0x08, "AMD Ryzen 7 1800X"), 0.0);
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 7 2700X"), 0.0);
        // Substrings inside future SKU names must not trigger offsets.
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 5 1600X3D"), 0.0);
        assert_eq!(model_offset(0x17, 0x08, "AMD Ryzen 7 2700X3D"), 0.0);
        assert_eq!(
            model_offset(0x17, 0x01, "AMD Ryzen Threadripper 19999X"),
            0.0
        );
        assert_eq!(
            model_offset(0x17, 0x08, "AMD Ryzen Threadripper 3900X"),
            0.0
        );
        assert_eq!(
            model_offset(0x17, 0x08, "AMD Ryzen Threadripper 29900X"),
            0.0
        );
        // Known SKU token with an ordinary suffix still matches; future
        // SKU tokens containing the old digits do not.
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 7 1800X Mobile"), -20.0);
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 7 1800X3D"), 0.0);
        assert_eq!(model_offset(0x17, 0x01, "AMD Ryzen 7 7800X3D"), 0.0);
        assert_eq!(model_offset(0x17, 0x08, "AMD Ryzen 7 2700X3D"), 0.0);
    }

    #[test]
    fn decode_temperature_matches_captured_smn_values() {
        // Normal load: raw 0x2D000000 -> 360 * 0.125 = 45°C with no ranges.
        let normal = 0x2D00_0000;
        assert_eq!(
            decode_temperature(normal, 0x1A, 0x44, "AMD Ryzen 7 9700X 8-Core Processor"),
            Some(45.0)
        );
        // The same register on a 2700X subtracts the 10°C model offset.
        assert_eq!(
            decode_temperature(normal, 0x17, 0x08, "AMD Ryzen 7 2700X"),
            Some(35.0)
        );
        // High temperature with the range-select bit set: 144 - 49 = 95°C
        // before offset; an 1800X reports 75°C Tdie.
        let ranged = 0x9008_0000;
        assert_eq!(
            decode_temperature(ranged, 0x17, 0x01, "AMD Ryzen 7 1800X"),
            Some(75.0)
        );
        // Both TJ select bits set trigger the same -49°C range adjustment:
        // 0x2F0 * 0.125 = 94°C; 94 - 49 = 45°C; 9700X has no offset.
        let tj_selected = 0x5E03_0000;
        assert_eq!(
            decode_temperature(tj_selected, 0x1A, 0x44, "AMD Ryzen 7 9700X"),
            Some(45.0)
        );
        // High load on a Threadripper 1950X: the range value 0x90000000 is
        // 144°C before the -49 adjustment, then the -27°C model offset gives
        // 68°C Tdie.
        assert_eq!(
            decode_temperature(ranged, 0x17, 0x01, "AMD Ryzen Threadripper 1950X"),
            Some(68.0)
        );
        // Invalid/zeroed registers are rejected instead of reporting values.
        assert_eq!(decode_temperature(0, 0x17, 0x08, "AMD Ryzen 7 2700X"), None);
        assert_eq!(decode_temperature(u32::MAX, 0x17, 0x08, "AMD Ryzen 7 2700X"), None);
    }
}
