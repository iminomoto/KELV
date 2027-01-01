//! Shared CPU identity (CPUID) and support classification for CPU temperature
//! providers. Hardware detection is CPUID-only; no driver is touched here.

const EXTENDED_BRAND_LEAF_START: u32 = 0x8000_0002;
const EXTENDED_BRAND_LEAF_END: u32 = 0x8000_0004;
const UNKNOWN_CPU_NAME: &str = "unknown CPU";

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

            let max_extended_leaf = __cpuid(0x8000_0000).eax;
            let name = brand_from_cpuid(max_extended_leaf, |leaf| {
                let part = __cpuid(leaf);
                [part.eax, part.ebx, part.ecx, part.edx]
            });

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
            name: UNKNOWN_CPU_NAME.to_owned(),
            family: 0,
            model: 0,
        }
    }

    pub fn kind(&self) -> CpuKind {
        classify_cpu(&self.vendor, self.family)
    }
}

/// Reads the 48-byte extended brand string only when CPUID advertises the
/// final required extended leaf (`0x8000_0004`). Older CPUs or hypervisors
/// that truncate the extended range fall back to a safe unknown name instead
/// of querying unsupported leaves.
fn brand_from_cpuid(max_extended_leaf: u32, mut leaf: impl FnMut(u32) -> [u32; 4]) -> String {
    if max_extended_leaf < EXTENDED_BRAND_LEAF_END {
        return UNKNOWN_CPU_NAME.to_owned();
    }
    let mut brand_bytes = Vec::with_capacity(48);
    for leaf_id in EXTENDED_BRAND_LEAF_START..=EXTENDED_BRAND_LEAF_END {
        for register in leaf(leaf_id) {
            brand_bytes.extend_from_slice(&register.to_le_bytes());
        }
    }
    let brand = String::from_utf8_lossy(&brand_bytes);
    let brand = brand.trim_matches(char::from(0)).trim();
    if brand.is_empty() {
        UNKNOWN_CPU_NAME.to_owned()
    } else {
        brand.to_owned()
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

    fn brand_leaves(text: &str) -> [[u32; 4]; 3] {
        let mut bytes = [0u8; 48];
        let source = text.as_bytes();
        let length = source.len().min(bytes.len());
        bytes[..length].copy_from_slice(&source[..length]);
        let mut leaves = [[0u32; 4]; 3];
        for (chunk_index, chunk) in bytes.as_chunks::<16>().0.iter().enumerate() {
            for (word_index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
                leaves[chunk_index][word_index] = u32::from_le_bytes(*word);
            }
        }
        leaves
    }

    #[test]
    fn brand_string_reads_extended_leaves_when_supported() {
        let leaves = brand_leaves("AMD Ryzen 7 9700X 8-Core Processor");
        let mut requested = Vec::new();
        let name = brand_from_cpuid(0x8000_0004, |leaf_id| {
            requested.push(leaf_id);
            match leaf_id {
                EXTENDED_BRAND_LEAF_START => leaves[0],
                0x8000_0003 => leaves[1],
                EXTENDED_BRAND_LEAF_END => leaves[2],
                other => panic!("unexpected CPUID leaf {other:#x}"),
            }
        });
        assert_eq!(name, "AMD Ryzen 7 9700X 8-Core Processor");
        assert_eq!(
            requested,
            vec![
                EXTENDED_BRAND_LEAF_START,
                0x8000_0003,
                EXTENDED_BRAND_LEAF_END
            ]
        );
    }

    #[test]
    fn brand_string_falls_back_without_supported_extended_leaf() {
        for max_leaf in [0, 0x8000_0000, 0x8000_0001, 0x8000_0003] {
            let mut calls = 0;
            let name = brand_from_cpuid(max_leaf, |_| {
                calls += 1;
                [0; 4]
            });
            assert_eq!(name, UNKNOWN_CPU_NAME);
            assert_eq!(calls, 0, "must not query unsupported leaves for {max_leaf:#x}");
        }

        // A supported leaf range containing only NUL/whitespace also falls
        // back to a non-empty unknown name.
        let name = brand_from_cpuid(0x8000_0004, |_| [0; 4]);
        assert_eq!(name, UNKNOWN_CPU_NAME);
    }

    #[test]
    fn host_identity_is_nonempty() {
        let identity = CpuIdentity::read();
        assert!(!identity.vendor.is_empty());
        assert!(!identity.name.is_empty());
    }
}
