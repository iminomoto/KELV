//! Hardware-gated GPU provider selection and loading.
//!
//! Detection uses only lightweight Windows SetupAPI/registry adapter inventory
//! (no vendor DLLs are loaded while classifying). At most one provider is
//! selected with fixed priority:
//! NVIDIA discrete -> AMD discrete -> Intel integrated -> AMD integrated.
//! Only the selected vendor's user-mode library is loaded. If that library is
//! missing or unsupported, the GPU result is unavailable; there is no fallback
//! to another vendor.

use crate::adl::AdlGpu;
use crate::igcl::IgclGpu;
use crate::nvidia::NvApi;

use std::ptr;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey, DICS_FLAG_GLOBAL, DIGCF_PRESENT,
    DIREG_DRV, GUID_DEVCLASS_DISPLAY, HDEVINFO, SP_DEVINFO_DATA, SPDRP_ADDRESS, SPDRP_BUSNUMBER,
    SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SPDRP_HARDWAREID, SPDRP_LOCATION_INFORMATION,
};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegQueryValueExW, HKEY, KEY_READ, REG_BINARY, REG_DWORD, REG_QWORD,
};

const INVALID_HDEVINFO: HDEVINFO = -1isize;
const MAX_DISPLAY_ADAPTERS: u32 = 256;
const MAX_PROPERTY_BYTES: u32 = 64 * 1024;
const FOUR_GIB: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    pub fn new(bus: u8, device: u8, function: u8) -> Option<Self> {
        (device <= 31 && function <= 7).then_some(Self {
            bus,
            device,
            function,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
}

impl GpuVendor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuKind {
    Discrete,
    Integrated,
}

impl GpuKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Discrete => "discrete",
            Self::Integrated => "integrated",
        }
    }
}

/// One present display-class adapter discovered from SetupAPI/registry data.
/// Contains no vendor-library state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub vendor: GpuVendor,
    pub kind: GpuKind,
    pub name: String,
    pub memory_bytes: u64,
    pub pci: Option<PciAddress>,
}

/// Provider family selected for the single GPU temperature/name slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    Nvidia,
    Amd,
    Intel,
}

impl ProviderKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
        }
    }

    pub fn module_label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVAPI (nvapi64.dll)",
            Self::Amd => "ADL (atiadlxx.dll)",
            Self::Intel => "IGCL (ControlLib.dll)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub kind: ProviderKind,
    pub adapter: AdapterInfo,
}

/// Vendor user-mode provider wrapper. At most one instance exists in `Sensors`.
pub enum GpuProvider {
    Nvidia(NvApi),
    Amd(AdlGpu),
    Intel(IgclGpu),
}

impl GpuProvider {
    pub fn kind(&self) -> ProviderKind {
        match self {
            Self::Nvidia(_) => ProviderKind::Nvidia,
            Self::Amd(_) => ProviderKind::Amd,
            Self::Intel(_) => ProviderKind::Intel,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Nvidia(provider) => provider.name.as_str(),
            Self::Amd(provider) => provider.name(),
            Self::Intel(provider) => provider.name(),
        }
    }

    pub fn temperature_c(&self) -> Option<f32> {
        match self {
            Self::Nvidia(provider) => provider.temperature_c(),
            Self::Amd(provider) => provider.temperature_c(),
            Self::Intel(provider) => provider.temperature_c(),
        }
    }

    pub fn driver_label(&self) -> &'static str {
        self.kind().module_label()
    }
}

/// Backend loader boundary. Unit tests substitute a recording loader to prove
/// that unselected vendor loaders are never called and that a failed selected
/// loader does not cascade to another provider.
pub trait GpuLoader {
    type Provider;

    fn load_nvidia(&self, adapter: &AdapterInfo) -> Option<Self::Provider>;
    fn load_amd(&self, adapter: &AdapterInfo) -> Option<Self::Provider>;
    fn load_intel(&self, adapter: &AdapterInfo) -> Option<Self::Provider>;
}

struct SystemLoader;

impl GpuLoader for SystemLoader {
    type Provider = GpuProvider;

    fn load_nvidia(&self, _adapter: &AdapterInfo) -> Option<Self::Provider> {
        let api = NvApi::load()?;
        // Register the 1 s utilization callback so GPU load is available
        // alongside the temperature read; failure leaves load as None.
        api.register_utilization(1000);
        Some(GpuProvider::Nvidia(api))
    }

    fn load_amd(&self, adapter: &AdapterInfo) -> Option<Self::Provider> {
        AdlGpu::load(adapter).map(GpuProvider::Amd)
    }

    fn load_intel(&self, adapter: &AdapterInfo) -> Option<Self::Provider> {
        IgclGpu::load(adapter).map(GpuProvider::Intel)
    }
}

pub struct GpuInit {
    pub provider: Option<GpuProvider>,
    pub status: String,
}

/// Loads the single highest-priority GPU provider from an already-detected
/// adapter inventory (SetupAPI/registry detection is done separately so all
/// lightweight hardware detection can complete before any vendor DLL loads).
pub fn load_from_inventory(enabled: bool, adapters: &[AdapterInfo]) -> GpuInit {
    if !enabled {
        return GpuInit {
            provider: None,
            status: "GPU provider disabled".to_owned(),
        };
    }

    let Some(selection) = select_provider(adapters) else {
        return GpuInit {
            provider: None,
            status: format!(
                "GPU unavailable: no supported GPU provider among display adapters [{}]",
                inventory_summary(adapters)
            ),
        };
    };

    let selected_kind = selection.adapter.kind;
    let selected_name = selection.adapter.name.clone();
    let selected_provider = selection.kind;
    match load_for_selection(&selection, &SystemLoader) {
        Some(provider) => GpuInit {
            status: format!("{}; {}", provider.name(), provider.driver_label()),
            provider: Some(provider),
        },
        None => GpuInit {
            provider: None,
            status: format!(
                "GPU unavailable: selected {} {} '{}' but {} is unavailable or unsupported",
                selected_provider.label(),
                selected_kind.label(),
                selected_name,
                selected_provider.module_label()
            ),
        },
    }
}

/// Pure priority selection over the lightweight adapter inventory. Returns at
/// most one provider selection; Intel discrete adapters are not candidates.
pub fn select_provider(adapters: &[AdapterInfo]) -> Option<Selection> {
    let adapter = adapters
        .iter()
        .find(|adapter| adapter.vendor == GpuVendor::Nvidia && adapter.kind == GpuKind::Discrete)
        .or_else(|| {
            adapters
                .iter()
                .find(|adapter| adapter.vendor == GpuVendor::Amd && adapter.kind == GpuKind::Discrete)
        })
        .or_else(|| {
            adapters.iter().find(|adapter| {
                adapter.vendor == GpuVendor::Intel && adapter.kind == GpuKind::Integrated
            })
        })
        .or_else(|| {
            adapters.iter().find(|adapter| {
                adapter.vendor == GpuVendor::Amd && adapter.kind == GpuKind::Integrated
            })
        })?;

    let kind = match adapter.vendor {
        GpuVendor::Nvidia => ProviderKind::Nvidia,
        GpuVendor::Amd => ProviderKind::Amd,
        GpuVendor::Intel => ProviderKind::Intel,
    };
    Some(Selection {
        kind,
        adapter: adapter.clone(),
    })
}

fn load_for_selection<L: GpuLoader>(selection: &Selection, loader: &L) -> Option<L::Provider> {
    match selection.kind {
        ProviderKind::Nvidia => loader.load_nvidia(&selection.adapter),
        ProviderKind::Amd => loader.load_amd(&selection.adapter),
        ProviderKind::Intel => loader.load_intel(&selection.adapter),
    }
}

#[cfg(test)]
pub fn load_selected<L: GpuLoader>(adapters: &[AdapterInfo], loader: &L) -> Option<L::Provider> {
    let selection = select_provider(adapters)?;
    load_for_selection(&selection, loader)
}

#[cfg(test)]
pub fn load_with<L: GpuLoader>(
    enabled: bool,
    adapters: &[AdapterInfo],
    loader: &L,
) -> Option<L::Provider> {
    if !enabled {
        return None;
    }
    load_selected(adapters, loader)
}

/// Enumerates present display-class adapters through SetupAPI and reads names,
/// memory sizes and PCI addresses from device properties/registry values.
/// Never loads a vendor DLL.
pub fn detect_adapters() -> Vec<AdapterInfo> {
    let mut adapters = Vec::new();
    unsafe {
        let device_set = SetupDiGetClassDevsW(
            &GUID_DEVCLASS_DISPLAY,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT,
        );
        if device_set == INVALID_HDEVINFO {
            return adapters;
        }
        for index in 0..MAX_DISPLAY_ADAPTERS {
            let mut device_info: SP_DEVINFO_DATA = std::mem::zeroed();
            device_info.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(device_set, index, &mut device_info) == 0 {
                break;
            }
            if let Some(adapter) = adapter_from_device(device_set, &device_info) {
                adapters.push(adapter);
            }
        }
        SetupDiDestroyDeviceInfoList(device_set);
    }
    adapters
}

unsafe fn adapter_from_device(
    device_set: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
) -> Option<AdapterInfo> {
    let hardware_ids = device_strings(device_set, device_info, SPDRP_HARDWAREID)?;
    let vendor = vendor_from_hardware_ids(&hardware_ids)?;
    let name = device_string(device_set, device_info, SPDRP_FRIENDLYNAME)
        .or_else(|| device_string(device_set, device_info, SPDRP_DEVICEDESC))
        .unwrap_or_else(|| format!("{} GPU", vendor.label()));
    let memory_bytes = adapter_memory_bytes(device_set, device_info);
    let kind = classify_gpu(vendor, &name, memory_bytes);
    let pci = adapter_pci_address(device_set, device_info);
    Some(AdapterInfo {
        vendor,
        kind,
        name,
        memory_bytes,
        pci,
    })
}

pub fn vendor_from_hardware_ids(ids: &[String]) -> Option<GpuVendor> {
    ids.iter().find_map(|id| vendor_from_hardware_id(id))
}

pub fn vendor_from_hardware_id(hardware_id: &str) -> Option<GpuVendor> {
    let upper = hardware_id.to_ascii_uppercase();
    if !upper.starts_with("PCI\\") {
        return None;
    }
    for (index, _) in upper.match_indices("VEN_") {
        let tail = &upper[index + 4..];
        let digits: String = tail
            .chars()
            .take_while(|character| character.is_ascii_hexdigit())
            .take(4)
            .collect();
        if digits.len() != 4 {
            continue;
        }
        let Ok(vendor_id) = u16::from_str_radix(&digits, 16) else {
            continue;
        };
        match vendor_id {
            0x10DE => return Some(GpuVendor::Nvidia),
            0x1002 => return Some(GpuVendor::Amd),
            0x8086 => return Some(GpuVendor::Intel),
            _ => {}
        }
    }
    None
}

pub fn classify_gpu(vendor: GpuVendor, name: &str, memory_bytes: u64) -> GpuKind {
    match vendor {
        GpuVendor::Nvidia => GpuKind::Discrete,
        GpuVendor::Amd => {
            if amd_is_discrete(name, memory_bytes) {
                GpuKind::Discrete
            } else {
                GpuKind::Integrated
            }
        }
        GpuVendor::Intel => {
            if intel_is_discrete(name, memory_bytes) {
                GpuKind::Discrete
            } else {
                GpuKind::Integrated
            }
        }
    }
}

fn normalize_name(name: &str) -> String {
    let upper = name.to_ascii_uppercase();
    let cleaned = upper
        .replace("(TM)", " ")
        .replace("(R)", " ")
        .replace("(C)", " ");
    let mut normalized = String::with_capacity(cleaned.len());
    let mut pending_space = false;
    for character in cleaned.chars() {
        if character.is_ascii_alphanumeric() {
            if pending_space && !normalized.is_empty() {
                normalized.push(' ');
            }
            normalized.push(character);
            pending_space = false;
        } else {
            pending_space = true;
        }
    }
    normalized
}

fn amd_is_discrete(name: &str, memory_bytes: u64) -> bool {
    if memory_bytes >= FOUR_GIB {
        return true;
    }
    let normalized = normalize_name(name);
    const DISCRETE_PATTERNS: [&str; 11] = [
        "RADEON RX",
        "RADEON PRO",
        "FIREPRO",
        "FIREGL",
        "INSTINCT",
        "RADEON HD",
        "RADEON R9",
        "VEGA 56",
        "VEGA 64",
        "RADEON VII",
        "VEGA VII",
    ];
    if DISCRETE_PATTERNS
        .iter()
        .any(|pattern| normalized.contains(pattern))
    {
        return true;
    }
    normalized.contains("RADEON R7") && !normalized.contains("GRAPHICS")
}

fn intel_is_discrete(name: &str, memory_bytes: u64) -> bool {
    if memory_bytes >= FOUR_GIB {
        return true;
    }
    let normalized = normalize_name(name);
    if normalized.contains("DATA CENTER") || normalized.contains("PONTE VECCHIO") {
        return true;
    }
    normalized.match_indices("ARC").any(|(index, _)| {
        let tail = &normalized[index + "ARC".len()..];
        let Some(token) = tail.split_whitespace().next() else {
            return false;
        };
        if token == "PRO" {
            return true;
        }
        let mut characters = token.chars();
        matches!(
            (characters.next(), characters.next()),
            (Some('A' | 'B'), Some(next)) if next.is_ascii_digit()
        )
    })
}

pub fn parse_location_info(text: &str) -> Option<PciAddress> {
    let lower = text.to_ascii_lowercase();
    let bus = number_after_keyword(&lower, "bus ")?;
    let device = number_after_keyword(&lower, "device ")?;
    let function = number_after_keyword(&lower, "function ")?;
    PciAddress::new(bus, device, function)
}

fn number_after_keyword(text: &str, keyword: &str) -> Option<u8> {
    let start = text.find(keyword)? + keyword.len();
    let rest = text[start..].trim_start();
    let digits: String = rest
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u8>().ok()
    }
}

pub fn pci_address_from_bus_address(bus: u32, address: u32) -> Option<PciAddress> {
    let bus = u8::try_from(bus).ok()?;
    let device = u8::try_from((address >> 16) & 0xFFFF).ok()?;
    let function = u8::try_from(address & 0xFFFF).ok()?;
    PciAddress::new(bus, device, function)
}

pub fn parse_size_value(value_type: u32, data: &[u8]) -> Option<u64> {
    match value_type {
        REG_QWORD if data.len() >= 8 => {
            let bytes: [u8; 8] = data[..8].try_into().ok()?;
            Some(u64::from_le_bytes(bytes))
        }
        REG_DWORD if data.len() >= 4 => {
            let bytes: [u8; 4] = data[..4].try_into().ok()?;
            Some(u64::from(u32::from_le_bytes(bytes)))
        }
        REG_BINARY if data.len() == 8 => {
            let bytes: [u8; 8] = data.try_into().ok()?;
            Some(u64::from_le_bytes(bytes))
        }
        REG_BINARY if data.len() == 4 => {
            let bytes: [u8; 4] = data.try_into().ok()?;
            Some(u64::from(u32::from_le_bytes(bytes)))
        }
        _ => None,
    }
}

unsafe fn adapter_pci_address(
    device_set: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
) -> Option<PciAddress> {
    if let Some(location) = device_string(device_set, device_info, SPDRP_LOCATION_INFORMATION) {
        if let Some(address) = parse_location_info(&location) {
            return Some(address);
        }
    }
    let bus = device_u32(device_set, device_info, SPDRP_BUSNUMBER)?;
    let address = device_u32(device_set, device_info, SPDRP_ADDRESS)?;
    pci_address_from_bus_address(bus, address)
}

unsafe fn adapter_memory_bytes(device_set: HDEVINFO, device_info: &SP_DEVINFO_DATA) -> u64 {
    let key = SetupDiOpenDevRegKey(
        device_set,
        device_info,
        DICS_FLAG_GLOBAL,
        0,
        DIREG_DRV,
        KEY_READ,
    );
    if key.is_null() || key == INVALID_HANDLE_VALUE {
        return 0;
    }
    let memory = read_registry_size(key, "HardwareInformation.qwMemorySize")
        .or_else(|| read_registry_size(key, "HardwareInformation.MemorySize"))
        .unwrap_or(0);
    RegCloseKey(key);
    memory
}

fn read_registry_size(key: HKEY, value_name: &str) -> Option<u64> {
    let name = wide(value_name);
    let mut value_type = 0u32;
    let mut size = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null(),
            &mut value_type,
            ptr::null_mut(),
            &mut size,
        )
    };
    if status != 0 || size == 0 || size > 8 {
        return None;
    }
    let mut buffer = [0u8; 8];
    let mut actual = buffer.len() as u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null(),
            &mut value_type,
            buffer.as_mut_ptr(),
            &mut actual,
        )
    };
    if status != 0 {
        return None;
    }
    parse_size_value(value_type, &buffer[..(actual as usize).min(buffer.len())])
}

unsafe fn device_property(
    device_set: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
    property: u32,
) -> Option<(u32, Vec<u8>)> {
    let mut property_type = 0u32;
    let mut required = 0u32;
    SetupDiGetDeviceRegistryPropertyW(
        device_set,
        device_info,
        property,
        &mut property_type,
        ptr::null_mut(),
        0,
        &mut required,
    );
    if required == 0 || required > MAX_PROPERTY_BYTES {
        return None;
    }
    let mut buffer = vec![0u8; required as usize];
    let mut actual_type = 0u32;
    let ok = SetupDiGetDeviceRegistryPropertyW(
        device_set,
        device_info,
        property,
        &mut actual_type,
        buffer.as_mut_ptr(),
        required,
        ptr::null_mut(),
    );
    (ok != 0).then_some((actual_type, buffer))
}

unsafe fn device_string(
    device_set: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
    property: u32,
) -> Option<String> {
    let (_, bytes) = device_property(device_set, device_info, property)?;
    let text = utf16_string(&bytes);
    (!text.is_empty()).then_some(text)
}

unsafe fn device_strings(
    device_set: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
    property: u32,
) -> Option<Vec<String>> {
    let (_, bytes) = device_property(device_set, device_info, property)?;
    let strings = utf16_multi_string(&bytes);
    (!strings.is_empty()).then_some(strings)
}

unsafe fn device_u32(
    device_set: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
    property: u32,
) -> Option<u32> {
    let (_, bytes) = device_property(device_set, device_info, property)?;
    let bytes: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn utf16_units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect()
}

fn utf16_string(bytes: &[u8]) -> String {
    let units = utf16_units(bytes);
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end]).trim().to_owned()
}

fn utf16_multi_string(bytes: &[u8]) -> Vec<String> {
    let units = utf16_units(bytes);
    let mut strings = Vec::new();
    let mut start = 0usize;
    for index in 0..=units.len() {
        if index == units.len() || units[index] == 0 {
            if index > start {
                let text = String::from_utf16_lossy(&units[start..index])
                    .trim()
                    .to_owned();
                if !text.is_empty() {
                    strings.push(text);
                }
            }
            start = index + 1;
        }
    }
    strings
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn inventory_summary(adapters: &[AdapterInfo]) -> String {
    if adapters.is_empty() {
        return "none detected".to_owned();
    }
    adapters
        .iter()
        .map(|adapter| {
            let name = if adapter.name.is_empty() {
                "unnamed display adapter"
            } else {
                adapter.name.as_str()
            };
            format!(
                "{name} ({}, {})",
                adapter.vendor.label(),
                adapter.kind.label()
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::REG_SZ;
    use std::cell::RefCell;

    fn discrete(vendor: GpuVendor, name: &str) -> AdapterInfo {
        AdapterInfo {
            vendor,
            kind: GpuKind::Discrete,
            name: name.to_owned(),
            memory_bytes: 0,
            pci: None,
        }
    }

    fn integrated(vendor: GpuVendor, name: &str) -> AdapterInfo {
        AdapterInfo {
            vendor,
            kind: GpuKind::Integrated,
            name: name.to_owned(),
            memory_bytes: 0,
            pci: None,
        }
    }

    fn utf16z(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    #[test]
    fn vendor_is_parsed_from_pci_hardware_ids_only() {
        assert_eq!(
            vendor_from_hardware_id(r"PCI\VEN_10DE&DEV_2684&SUBSYS_000010DE"),
            Some(GpuVendor::Nvidia)
        );
        assert_eq!(
            vendor_from_hardware_id(r"pci\ven_1002&dev_744c"),
            Some(GpuVendor::Amd)
        );
        assert_eq!(
            vendor_from_hardware_id(r"PCI\VEN_8086&DEV_7D55"),
            Some(GpuVendor::Intel)
        );
        assert_eq!(
            vendor_from_hardware_ids(&[
                r"PCI\VEN_1414&DEV_0080".to_owned(),
                r"PCI\VEN_1002&DEV_164E".to_owned(),
            ]),
            Some(GpuVendor::Amd)
        );
        assert_eq!(
            vendor_from_hardware_ids(&[r"PCI\VEN_1414&DEV_0080".to_owned()]),
            None
        );
        assert_eq!(vendor_from_hardware_id(r"USB\VEN_10DE&DEV_0000"), None);
        assert_eq!(vendor_from_hardware_id("not a hardware id"), None);
    }

    #[test]
    fn nvidia_adapters_are_discrete_regardless_of_memory() {
        assert_eq!(
            classify_gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 5070", 0),
            GpuKind::Discrete
        );
        assert_eq!(
            classify_gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 5070", 12 << 30),
            GpuKind::Discrete
        );
    }

    #[test]
    fn intel_integrated_and_discrete_names_are_classified() {
        let integrated_names = [
            "Intel(R) Arc(TM) 140V Graphics",
            "Intel(R) Arc(TM) Graphics",
            "Intel(R) UHD Graphics 770",
            "Intel(R) Iris(R) Xe Graphics",
        ];
        for name in integrated_names {
            assert_eq!(
                classify_gpu(GpuVendor::Intel, name, 128 << 20),
                GpuKind::Integrated,
                "{name}"
            );
        }

        let discrete_names = [
            "Intel(R) Arc(TM) A770 Graphics",
            "Intel(R) Arc(TM) A580 Graphics",
            "Intel(R) Arc(TM) B580 Graphics",
            "Intel(R) Arc(TM) Pro A60 Graphics",
            "Intel(R) Arc Pro B60 Graphics",
            "Intel(R) Data Center GPU Flex 170",
            "Intel(R) Data Center GPU Max 1550",
        ];
        for name in discrete_names {
            assert_eq!(
                classify_gpu(GpuVendor::Intel, name, 0),
                GpuKind::Discrete,
                "{name}"
            );
        }

        assert_eq!(
            classify_gpu(GpuVendor::Intel, "Intel(R) Graphics", FOUR_GIB),
            GpuKind::Discrete
        );
        assert_eq!(
            classify_gpu(GpuVendor::Intel, "Intel(R) Graphics", FOUR_GIB - 1),
            GpuKind::Integrated
        );
    }

    #[test]
    fn amd_integrated_and_discrete_names_are_classified() {
        let integrated_names = [
            "AMD Radeon(TM) Graphics",
            "AMD Radeon(TM) 780M Graphics",
            "AMD Radeon Vega 8 Graphics",
            "AMD Radeon(TM) R7 Graphics",
            "AMD Radeon(TM) Vega 3 Graphics",
        ];
        for name in integrated_names {
            assert_eq!(
                classify_gpu(GpuVendor::Amd, name, 512 << 20),
                GpuKind::Integrated,
                "{name}"
            );
        }

        let discrete_names = [
            "AMD Radeon(TM) RX 7900 XTX",
            "AMD Radeon(TM) RX 6500 XT",
            "AMD Radeon(TM) Pro W7900",
            "AMD FirePro(TM) W5000",
            "AMD FireGL(TM) V7600",
            "AMD Instinct(TM) MI300X",
            "AMD Radeon(TM) HD 7750",
            "AMD Radeon(TM) R9 290",
            "AMD Radeon(TM) R7 260X",
            "AMD Radeon(TM) RX Vega 64",
            "AMD Radeon(TM) Vega 56",
            "AMD Radeon(TM) VII",
        ];
        for name in discrete_names {
            assert_eq!(
                classify_gpu(GpuVendor::Amd, name, 0),
                GpuKind::Discrete,
                "{name}"
            );
        }

        assert_eq!(
            classify_gpu(GpuVendor::Amd, "AMD Radeon(TM) Graphics", FOUR_GIB),
            GpuKind::Discrete
        );
        assert_eq!(
            classify_gpu(GpuVendor::Amd, "AMD Radeon(TM) Graphics", FOUR_GIB - 1),
            GpuKind::Integrated
        );
    }

    #[test]
    fn provider_priority_is_nvidia_discrete_then_amd_discrete_then_intel_then_amd_igpu() {
        let nvidia = discrete(GpuVendor::Nvidia, "RTX 5070");
        let amd_dgpu = discrete(GpuVendor::Amd, "Radeon RX 7900 XTX");
        let intel_igpu = integrated(GpuVendor::Intel, "Arc 140V");
        let amd_igpu = integrated(GpuVendor::Amd, "Radeon Graphics");

        let all = [
            amd_igpu.clone(),
            intel_igpu.clone(),
            amd_dgpu.clone(),
            nvidia.clone(),
        ];
        let selection = select_provider(&all).expect("selection");
        assert_eq!(selection.kind, ProviderKind::Nvidia);
        assert_eq!(selection.adapter, nvidia);

        let without_nvidia = [amd_igpu.clone(), intel_igpu.clone(), amd_dgpu.clone()];
        let selection = select_provider(&without_nvidia).expect("selection");
        assert_eq!(selection.kind, ProviderKind::Amd);
        assert_eq!(selection.adapter, amd_dgpu);

        let integrated_only = [amd_igpu.clone(), intel_igpu.clone()];
        let selection = select_provider(&integrated_only).expect("selection");
        assert_eq!(selection.kind, ProviderKind::Intel);
        assert_eq!(selection.adapter, intel_igpu);

        let selection = select_provider(std::slice::from_ref(&amd_igpu)).expect("selection");
        assert_eq!(selection.kind, ProviderKind::Amd);
        assert_eq!(selection.adapter, amd_igpu);
    }

    #[test]
    fn unsupported_intel_discrete_and_missing_adapters_select_nothing() {
        let intel_dgpu = discrete(GpuVendor::Intel, "Intel Arc A770");
        let amd_igpu = integrated(GpuVendor::Amd, "Radeon Graphics");
        assert_eq!(
            select_provider(&[intel_dgpu.clone(), amd_igpu.clone()])
                .expect("amd igpu candidate")
                .kind,
            ProviderKind::Amd
        );
        assert!(select_provider(&[intel_dgpu]).is_none());
        assert!(select_provider(&[]).is_none());
    }

    struct RecordingLoader {
        attempts: RefCell<Vec<(ProviderKind, String)>>,
        failing: Vec<ProviderKind>,
    }

    impl RecordingLoader {
        fn new(failing: &[ProviderKind]) -> Self {
            Self {
                attempts: RefCell::new(Vec::new()),
                failing: failing.to_vec(),
            }
        }

        fn attempt(&self, kind: ProviderKind, adapter: &AdapterInfo) -> Option<String> {
            self.attempts
                .borrow_mut()
                .push((kind, adapter.name.clone()));
            if self.failing.contains(&kind) {
                None
            } else {
                Some(format!("{}:{}", kind.label(), adapter.name))
            }
        }

        fn attempts(&self) -> Vec<(ProviderKind, String)> {
            self.attempts.borrow().clone()
        }
    }

    impl GpuLoader for RecordingLoader {
        type Provider = String;

        fn load_nvidia(&self, adapter: &AdapterInfo) -> Option<String> {
            self.attempt(ProviderKind::Nvidia, adapter)
        }

        fn load_amd(&self, adapter: &AdapterInfo) -> Option<String> {
            self.attempt(ProviderKind::Amd, adapter)
        }

        fn load_intel(&self, adapter: &AdapterInfo) -> Option<String> {
            self.attempt(ProviderKind::Intel, adapter)
        }
    }

    #[test]
    fn only_the_selected_vendor_loader_is_called() {
        let nvidia = discrete(GpuVendor::Nvidia, "RTX 5070");
        let amd_dgpu = discrete(GpuVendor::Amd, "Radeon RX 7900 XTX");
        let intel_igpu = integrated(GpuVendor::Intel, "Arc 140V");
        let amd_igpu = integrated(GpuVendor::Amd, "Radeon Graphics");

        let loader = RecordingLoader::new(&[]);
        let loaded = load_with(
            true,
            &[
                amd_igpu.clone(),
                intel_igpu.clone(),
                amd_dgpu.clone(),
                nvidia.clone(),
            ],
            &loader,
        );
        assert_eq!(loaded.as_deref(), Some("NVIDIA:RTX 5070"));
        assert_eq!(loader.attempts(), vec![(ProviderKind::Nvidia, "RTX 5070".to_owned())]);

        let loader = RecordingLoader::new(&[]);
        let loaded = load_with(
            true,
            &[amd_igpu.clone(), intel_igpu.clone(), amd_dgpu.clone()],
            &loader,
        );
        assert_eq!(
            loaded.as_deref(),
            Some("AMD:Radeon RX 7900 XTX")
        );
        assert_eq!(
            loader.attempts(),
            vec![(ProviderKind::Amd, "Radeon RX 7900 XTX".to_owned())]
        );

        let loader = RecordingLoader::new(&[]);
        let loaded = load_with(true, &[amd_igpu.clone(), intel_igpu.clone()], &loader);
        assert_eq!(loaded.as_deref(), Some("Intel:Arc 140V"));
        assert_eq!(
            loader.attempts(),
            vec![(ProviderKind::Intel, "Arc 140V".to_owned())]
        );

        let loader = RecordingLoader::new(&[]);
        let loaded = load_with(true, &[amd_igpu], &loader);
        assert_eq!(loaded.as_deref(), Some("AMD:Radeon Graphics"));
        assert_eq!(
            loader.attempts(),
            vec![(ProviderKind::Amd, "Radeon Graphics".to_owned())]
        );
    }

    #[test]
    fn disabled_gpu_never_calls_any_loader() {
        let loader = RecordingLoader::new(&[]);
        let adapters = [discrete(GpuVendor::Nvidia, "RTX 5070")];
        assert_eq!(load_with(false, &adapters, &loader), None);
        assert!(loader.attempts().is_empty());
    }

    #[test]
    fn selected_loader_failure_does_not_fall_back_to_another_vendor() {
        let adapters = [
            integrated(GpuVendor::Amd, "Radeon Graphics"),
            integrated(GpuVendor::Intel, "Arc 140V"),
            discrete(GpuVendor::Amd, "Radeon RX 7900 XTX"),
            discrete(GpuVendor::Nvidia, "RTX 5070"),
        ];

        let nvidia_fails = RecordingLoader::new(&[ProviderKind::Nvidia]);
        assert_eq!(load_with(true, &adapters, &nvidia_fails), None);
        assert_eq!(
            nvidia_fails.attempts(),
            vec![(ProviderKind::Nvidia, "RTX 5070".to_owned())]
        );

        let without_nvidia = &adapters[..3];
        let amd_fails = RecordingLoader::new(&[ProviderKind::Amd]);
        assert_eq!(load_with(true, without_nvidia, &amd_fails), None);
        assert_eq!(
            amd_fails.attempts(),
            vec![(ProviderKind::Amd, "Radeon RX 7900 XTX".to_owned())]
        );

        let integrated_only = &adapters[..2];
        let intel_fails = RecordingLoader::new(&[ProviderKind::Intel]);
        assert_eq!(load_with(true, integrated_only, &intel_fails), None);
        assert_eq!(
            intel_fails.attempts(),
            vec![(ProviderKind::Intel, "Arc 140V".to_owned())]
        );

        let amd_igpu_only = &adapters[..1];
        let amd_igpu_fails = RecordingLoader::new(&[ProviderKind::Amd]);
        assert_eq!(load_with(true, amd_igpu_only, &amd_igpu_fails), None);
        assert_eq!(
            amd_igpu_fails.attempts(),
            vec![(ProviderKind::Amd, "Radeon Graphics".to_owned())]
        );
    }

    #[test]
    fn disabled_gpu_reports_disabled_without_loading_a_provider() {
        let init = load_from_inventory(false, &[discrete(GpuVendor::Nvidia, "RTX 5070")]);
        assert!(init.provider.is_none());
        assert_eq!(init.status, "GPU provider disabled");
    }

    #[test]
    fn pci_locations_parse_from_location_text_or_bus_address() {
        assert_eq!(
            parse_location_info("PCI bus 1, device 0, function 0"),
            Some(PciAddress {
                bus: 1,
                device: 0,
                function: 0
            })
        );
        assert_eq!(
            parse_location_info("PCI Bus 12 Device 3 Function 7"),
            Some(PciAddress {
                bus: 12,
                device: 3,
                function: 7
            })
        );
        assert_eq!(
            parse_location_info("@System32\\drivers\\pci.sys,#65536;PCI bus 1, device 0, function 0"),
            Some(PciAddress {
                bus: 1,
                device: 0,
                function: 0
            })
        );
        assert_eq!(parse_location_info("not a location"), None);
        assert_eq!(parse_location_info("PCI bus 1, device 99, function 0"), None);
        assert_eq!(
            pci_address_from_bus_address(1, 0),
            Some(PciAddress {
                bus: 1,
                device: 0,
                function: 0
            })
        );
        assert_eq!(
            pci_address_from_bus_address(2, (17 << 16) | 3),
            Some(PciAddress {
                bus: 2,
                device: 17,
                function: 3
            })
        );
        assert_eq!(pci_address_from_bus_address(256, 0), None);
        assert_eq!(pci_address_from_bus_address(0, 32 << 16), None);
    }

    #[test]
    fn registry_size_values_decode_qword_and_dword() {
        assert_eq!(
            parse_size_value(REG_QWORD, &(12u64 << 30).to_le_bytes()),
            Some(12u64 << 30)
        );
        assert_eq!(
            parse_size_value(REG_DWORD, &(512u32 << 20).to_le_bytes()),
            Some(512u64 << 20)
        );
        assert_eq!(
            parse_size_value(REG_BINARY, &(8u64 << 30).to_le_bytes()),
            Some(8u64 << 30)
        );
        assert_eq!(parse_size_value(REG_SZ, b"1024"), None);
        assert_eq!(parse_size_value(REG_QWORD, &[0; 4]), None);
    }

    #[test]
    fn utf16_device_properties_split_and_trim_strings() {
        let single = utf16z("NVIDIA GeForce RTX 5070");
        assert_eq!(utf16_string(&single), "NVIDIA GeForce RTX 5070");

        let mut multi = utf16z(r"PCI\VEN_10DE&DEV_2684");
        multi.extend(utf16z(r"PCI\VEN_10DE&CC_0300"));
        assert_eq!(
            utf16_multi_string(&multi),
            vec![
                r"PCI\VEN_10DE&DEV_2684".to_owned(),
                r"PCI\VEN_10DE&CC_0300".to_owned()
            ]
        );
        assert_eq!(
            utf16_multi_string(&utf16z("  spaced  ")),
            vec!["spaced".to_owned()]
        );
    }
}
