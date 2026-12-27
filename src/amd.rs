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
        let current = raw >> 21;
        if current == 0 || raw == u32::MAX {
            return None;
        }

        let mut temperature = (current * 125) as f32 * 0.001;
        let range_offset =
            raw & TEMP_RANGE_SEL_MASK != 0 || raw & TEMP_TJ_SEL_MASK == TEMP_TJ_SEL_MASK;
        if range_offset {
            temperature -= 49.0;
        }

        // The package reading is Tctl/Tdie on this class of CPUs. Only the
        // documented model-specific Tdie adjustments are relevant here.
        temperature += model_offset(&self.name);
        temperature.is_finite().then_some((raw, temperature))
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

fn model_offset(name: &str) -> f32 {
    if name.contains("1600X") || name.contains("1700X") || name.contains("1800X") {
        -20.0
    } else if name.contains("Threadripper 19") || name.contains("Threadripper 29") {
        -27.0
    } else if name.contains("2700X") {
        -10.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_offsets_match_documented_exceptions() {
        assert_eq!(model_offset("AMD Ryzen 7 2700X"), -10.0);
        assert_eq!(model_offset("AMD Ryzen 7 1800X"), -20.0);
        assert_eq!(model_offset("AMD Ryzen 7 9700X"), 0.0);
    }
}
