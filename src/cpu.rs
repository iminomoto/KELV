//! Shared CPU identity (CPUID) and support classification for CPU temperature
//! providers. Hardware detection is CPUID-only; no driver is touched here.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuKind {
    Amd,
    Intel,
    Unsupported,
}

#[derive(Clone, Debug)]
pub struct CpuIdentity {
    pub vendor: String,
    pub name: String,
    pub family: u8,
    pub model: u8,
}

impl CpuIdentity {
    pub fn read() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::__cpuid;

            let basic = __cpuid(0);
            let mut vendor_bytes = Vec::with_capacity(12);
            vendor_bytes.extend_from_slice(&basic.ebx.to_le_bytes());
            vendor_bytes.extend_from_slice(&basic.edx.to_le_bytes());
            vendor_bytes.extend_from_slice(&basic.ecx.to_le_bytes());
            let vendor = String::from_utf8_lossy(&vendor_bytes).into_owned();

            let features = __cpuid(1).eax;
            let base_family = ((features >> 8) & 0xF) as u8;
            let base_model = ((features >> 4) & 0xF) as u8;
            let extended_family = ((features >> 20) & 0xFF) as u8;
            let extended_model = ((features >> 16) & 0xF) as u8;
            let family = if base_family == 0xF {
                base_family.wrapping_add(extended_family)
            } else {
                base_family
            };
            let model = if base_family == 0xF || base_family == 0x6 {
                (extended_model << 4) | base_model
            } else {
                base_model
            };

            let mut brand_bytes = Vec::with_capacity(48);
            for leaf in 0x8000_0002..=0x8000_0004 {
                let part = __cpuid(leaf);
                for register in [part.eax, part.ebx, part.ecx, part.edx] {
                    brand_bytes.extend_from_slice(&register.to_le_bytes());
                }
            }
            let name = String::from_utf8_lossy(&brand_bytes)
                .trim_matches(char::from(0))
                .trim()
                .to_owned();

            Self {
                vendor,
                name,
                family,
                model,
            }
        }

        #[cfg(not(target_arch = "x86_64"))]
        Self {
            vendor: "unknown".to_owned(),
            name: "unknown CPU".to_owned(),
            family: 0,
            model: 0,
        }
    }

    pub fn kind(&self) -> CpuKind {
        classify_cpu(&self.vendor, self.family)
    }
}

pub fn classify_cpu(vendor: &str, family: u8) -> CpuKind {
    match vendor {
        "AuthenticAMD" if matches!(family, 0x17 | 0x19 | 0x1A) => CpuKind::Amd,
        "GenuineIntel" if family == 0x6 => CpuKind::Intel,
        _ => CpuKind::Unsupported,
    }
}

pub fn host_kind() -> CpuKind {
    CpuIdentity::read().kind()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_cpu_families_are_classified() {
        assert_eq!(classify_cpu("AuthenticAMD", 0x17), CpuKind::Amd);
        assert_eq!(classify_cpu("AuthenticAMD", 0x19), CpuKind::Amd);
        assert_eq!(classify_cpu("AuthenticAMD", 0x1A), CpuKind::Amd);
        assert_eq!(classify_cpu("GenuineIntel", 0x6), CpuKind::Intel);
    }

    #[test]
    fn unsupported_cpus_are_not_classified() {
        assert_eq!(classify_cpu("AuthenticAMD", 0x16), CpuKind::Unsupported);
        assert_eq!(classify_cpu("AuthenticAMD", 0x1B), CpuKind::Unsupported);
        assert_eq!(classify_cpu("GenuineIntel", 0xF), CpuKind::Unsupported);
        assert_eq!(classify_cpu("CentaurHauls", 0x6), CpuKind::Unsupported);
        assert_eq!(classify_cpu("unknown", 0), CpuKind::Unsupported);
    }

    #[test]
    fn host_identity_is_nonempty() {
        let identity = CpuIdentity::read();
        assert!(!identity.vendor.is_empty());
        assert!(!identity.name.is_empty());
    }
}
