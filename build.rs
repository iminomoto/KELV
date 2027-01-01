//! Build-time Windows resources without external tools.
//!
//! To avoid depending on `windres`/`rc.exe`, this script emits a minimal COFF
//! object with a `.rsrc` section containing the application icon and the
//! dark/light taskbar tray icon variants (RT_ICON + RT_GROUP_ICON), version
//! info (RT_VERSION), and — for release builds — the `requireAdministrator`
//! manifest (RT_MANIFEST).

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const RT_VERSION: u32 = 16;
const RT_MANIFEST: u32 = 24;
const LANG_NEUTRAL: u32 = 0;
const LANG_EN_US: u32 = 0x0409;

const APP_ICON_GROUP: u32 = 1;
const TRAY_DARK_ICON_GROUP: u32 = 2; // white mark for dark taskbars
const TRAY_LIGHT_ICON_GROUP: u32 = 3; // black mark for light taskbars

struct IconImage {
    width: u8,
    height: u8,
    color_count: u8,
    planes: u16,
    bit_count: u16,
    data: Vec<u8>,
}

type LanguageEntries = Vec<(u32, Vec<u8>)>;
type NameEntries = Vec<(u32, LanguageEntries)>;
type ResourceType = (u32, NameEntries);

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/tray-dark.ico");
    println!("cargo:rerun-if-changed=assets/tray-light.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-env-changed=KELV_NO_MANIFEST");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let profile = env::var("PROFILE").unwrap_or_default();
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());

    let icon_groups: [(u32, Vec<IconImage>); 3] = [
        (
            APP_ICON_GROUP,
            load_ico("assets/app.ico"),
        ),
        (
            TRAY_DARK_ICON_GROUP,
            load_ico("assets/tray-dark.ico"),
        ),
        (
            TRAY_LIGHT_ICON_GROUP,
            load_ico("assets/tray-light.ico"),
        ),
    ];

    let mut resources: Vec<ResourceType> = Vec::new();

    let mut icon_ids: NameEntries = Vec::new();
    let mut group_icons: NameEntries = Vec::new();
    let mut next_icon_id = 1u32;
    for (group_id, icons) in &icon_groups {
        let first_icon_id = next_icon_id;
        for image in icons {
            icon_ids.push((next_icon_id, vec![(LANG_NEUTRAL, image.data.clone())]));
            next_icon_id += 1;
        }
        group_icons.push((
            *group_id,
            vec![(LANG_NEUTRAL, build_group_icon(icons, first_icon_id))],
        ));
    }
    resources.push((RT_ICON, icon_ids));
    resources.push((RT_GROUP_ICON, group_icons));
    resources.push((
        RT_VERSION,
        vec![(1, vec![(LANG_EN_US, build_version_info(&version))])],
    ));

    if profile == "release" && env::var("KELV_NO_MANIFEST").as_deref() != Ok("1") {
        let manifest = fs::read("assets/app.manifest").expect("read assets/app.manifest");
        resources.push((
            RT_MANIFEST,
            vec![(1, vec![(LANG_EN_US, manifest)])],
        ));
    }

    resources.sort_by_key(|(type_id, _)| *type_id);
    let (rsrc, relocations) = build_resource_section(&resources);
    let object = build_coff_object(&rsrc, &relocations);
    let path = out_dir.join("kelv-resources.o");
    fs::write(&path, object).expect("write resource object");
    println!("cargo:rustc-link-arg={}", path.display());
}

fn load_ico(path: &str) -> Vec<IconImage> {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("cannot read icon asset {path}: {error}"));
    parse_ico(&bytes).unwrap_or_else(|error| panic!("invalid icon asset {path}: {error}"))
}

fn parse_ico(bytes: &[u8]) -> Result<Vec<IconImage>, String> {
    if bytes.len() < 6 {
        return Err(format!(
            "ICO header is truncated ({} bytes, need at least 6)",
            bytes.len()
        ));
    }
    let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
    if reserved != 0 {
        return Err(format!("ICO reserved field is {reserved}, expected 0"));
    }
    let kind = u16::from_le_bytes([bytes[2], bytes[3]]);
    if kind != 1 {
        return Err(format!("not an ICO file (type {kind}, expected 1)"));
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 {
        return Err("ICO directory contains no images".to_owned());
    }
    let directory_end = 6usize
        .checked_add(count.checked_mul(16).ok_or("ICO image count overflows")?)
        .ok_or("ICO directory size overflows")?;
    if bytes.len() < directory_end {
        return Err(format!(
            "ICO directory for {count} images needs {directory_end} bytes, file has {}",
            bytes.len()
        ));
    }
    let mut images = Vec::with_capacity(count);
    for index in 0..count {
        let offset = 6 + index * 16;
        let size = u32::from_le_bytes(
            bytes[offset + 8..offset + 12]
                .try_into()
                .map_err(|_| format!("image {index}: truncated size field"))?,
        ) as usize;
        let image_offset = u32::from_le_bytes(
            bytes[offset + 12..offset + 16]
                .try_into()
                .map_err(|_| format!("image {index}: truncated offset field"))?,
        ) as usize;
        let image_end = image_offset.checked_add(size).ok_or_else(|| {
            format!("image {index}: offset {image_offset} + size {size} overflows")
        })?;
        if size == 0 {
            return Err(format!("image {index}: zero-length image data"));
        }
        if image_end > bytes.len() {
            return Err(format!(
                "image {index}: data range {image_offset}..{image_end} exceeds file size {}",
                bytes.len()
            ));
        }
        images.push(IconImage {
            width: bytes[offset],
            height: bytes[offset + 1],
            color_count: bytes[offset + 2],
            planes: u16::from_le_bytes([bytes[offset + 4], bytes[offset + 5]]),
            bit_count: u16::from_le_bytes([bytes[offset + 6], bytes[offset + 7]]),
            data: bytes[image_offset..image_end].to_vec(),
        });
    }
    Ok(images)
}

fn build_group_icon(images: &[IconImage], first_icon_id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (index, image) in images.iter().enumerate() {
        out.push(image.width);
        out.push(image.height);
        out.push(image.color_count);
        out.push(0);
        out.extend_from_slice(&image.planes.to_le_bytes());
        out.extend_from_slice(&image.bit_count.to_le_bytes());
        out.extend_from_slice(&(image.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&((first_icon_id + index as u32) as u16).to_le_bytes());
    }
    out
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(|unit| unit.to_le_bytes()).collect()
}

fn pad4(bytes: &mut Vec<u8>) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
}

fn version_node(
    key: &str,
    value: &[u8],
    value_length: u16,
    value_type: u16,
    children: &[Vec<u8>],
) -> Vec<u8> {
    // VS_VERSIONINFO stores text (type 1) lengths in UTF-16 words and binary
    // values (type 0) in bytes. Validate the declared length so a malformed
    // node fails the build with a clear message instead of emitting a
    // truncated resource.
    let expected_len = if value_type == 1 {
        value.len() / 2
    } else {
        value.len()
    };
    if value_type == 1 && !value.len().is_multiple_of(2) {
        panic!(
            "version node {key:?}: text value has odd byte length {}",
            value.len()
        );
    }
    if usize::from(value_length) != expected_len {
        panic!(
            "version node {key:?}: declared length {value_length} does not match {} value bytes {} (expected {expected_len})",
            if value_type == 1 { "text" } else { "binary" },
            value.len()
        );
    }
    if key.encode_utf16().count() + 1 > usize::from(u16::MAX) {
        panic!("version node key {key:?} is too long");
    }
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&value_length.to_le_bytes());
    out.extend_from_slice(&value_type.to_le_bytes());
    out.extend_from_slice(&utf16(key));
    out.extend_from_slice(&[0, 0]);
    pad4(&mut out);
    out.extend_from_slice(value);
    pad4(&mut out);
    for child in children {
        out.extend_from_slice(child);
    }
    let length = u16::try_from(out.len()).unwrap_or_else(|_| {
        panic!(
            "version node {key:?}: {} bytes exceeds the 65535-byte VS_VERSIONINFO limit",
            out.len()
        )
    });
    out[0..2].copy_from_slice(&length.to_le_bytes());
    out
}

fn version_string(key: &str, value: &str) -> Vec<u8> {
    let mut bytes = utf16(value);
    bytes.extend_from_slice(&[0, 0]);
    let length = u16::try_from(value.encode_utf16().count() + 1)
        .unwrap_or_else(|_| panic!("version string {key:?} is too long"));
    version_node(key, &bytes, length, 1, &[])
}

fn build_version_info(version: &str) -> Vec<u8> {
    let parts: Vec<u32> = version
        .split(['.', '-'])
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect();
    let major = *parts.first().unwrap_or(&0);
    let minor = *parts.get(1).unwrap_or(&0);
    let patch = *parts.get(2).unwrap_or(&0);
    let build = *parts.get(3).unwrap_or(&0);

    let mut fixed = Vec::with_capacity(52);
    for value in [
        0xFEEF_04BDu32,
        0x0001_0000,
        (major << 16) | minor,
        (patch << 16) | build,
        (major << 16) | minor,
        (patch << 16) | build,
        0x3F,
        0,
        0x0004_0004,
        1,
        0,
        0,
        0,
    ] {
        fixed.extend_from_slice(&value.to_le_bytes());
    }

    let dotted = format!("{major}.{minor}.{patch}.{build}");
    let short = format!("{major}.{minor}.{patch}");
    let strings = [
        ("CompanyName", "KELV project"),
        ("FileDescription", "KELV - LM360 1-bit display monitor"),
        ("FileVersion", dotted.as_str()),
        ("InternalName", "kelv"),
        ("LegalCopyright", "MIT License"),
        ("OriginalFilename", "kelv.exe"),
        ("ProductName", "KELV"),
        ("ProductVersion", short.as_str()),
    ];
    let string_children: Vec<Vec<u8>> = strings
        .iter()
        .map(|(key, value)| version_string(key, value))
        .collect();
    let table = version_node("040904B0", &[], 0, 1, &string_children);
    let string_info = version_node("StringFileInfo", &[], 0, 1, &[table]);

    let translation = 0x0409_04B0u32.to_le_bytes();
    let var = version_node("Translation", &translation, 4, 0, &[]);
    let var_info = version_node("VarFileInfo", &[], 0, 1, &[var]);

    version_node(
        "VS_VERSION_INFO",
        &fixed,
        fixed.len() as u16,
        0,
        &[string_info, var_info],
    )
}

struct SectionBuilder {
    data: Vec<u8>,
}

impl SectionBuilder {
    fn new() -> Self {
        Self { data: Vec::new() }
    }

    fn align4(&mut self) {
        while !self.data.len().is_multiple_of(4) {
            self.data.push(0);
        }
    }

    fn reserve_dir(&mut self, count: usize) -> usize {
        self.align4();
        let offset = self.data.len();
        self.data.resize(offset + 16 + count * 8, 0);
        self.data[offset + 14..offset + 16].copy_from_slice(&(count as u16).to_le_bytes());
        offset
    }

    fn reserve_bytes(&mut self, size: usize) -> usize {
        self.align4();
        let offset = self.data.len();
        self.data.resize(offset + size, 0);
        offset
    }

    fn put_u32(&mut self, offset: usize, value: u32) {
        self.data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}

fn build_resource_section(resources: &[ResourceType]) -> (Vec<u8>, Vec<u32>) {
    let mut section = SectionBuilder::new();
    let root = section.reserve_dir(resources.len());
    let mut raw_blocks: Vec<(usize, &[u8])> = Vec::new();

    for (type_index, (type_id, names)) in resources.iter().enumerate() {
        let type_entry = root + 16 + type_index * 8;
        section.put_u32(type_entry, *type_id);
        let type_dir = section.reserve_dir(names.len());
        section.put_u32(type_entry + 4, 0x8000_0000 | type_dir as u32);

        for (name_index, (name_id, languages)) in names.iter().enumerate() {
            let name_entry = type_dir + 16 + name_index * 8;
            section.put_u32(name_entry, *name_id);
            let lang_dir = section.reserve_dir(languages.len());
            section.put_u32(name_entry + 4, 0x8000_0000 | lang_dir as u32);

            for (lang_index, (lang_id, data)) in languages.iter().enumerate() {
                let data_entry = section.reserve_bytes(16);
                let lang_entry = lang_dir + 16 + lang_index * 8;
                section.put_u32(lang_entry, *lang_id);
                section.put_u32(lang_entry + 4, data_entry as u32);
                raw_blocks.push((data_entry, data.as_slice()));
            }
        }
    }

    let mut relocations = Vec::with_capacity(raw_blocks.len());
    for (data_entry, data) in raw_blocks {
        section.align4();
        let data_offset = section.data.len();
        section.data.extend_from_slice(data);
        section.align4();
        // OffsetToData is an RVA in the final image. Store the section-relative
        // offset as the COFF addend and let an ADDR32NB relocation against
        // `.rsrc` add the section's RVA at link time.
        section.put_u32(data_entry, data_offset as u32);
        section.put_u32(data_entry + 4, data.len() as u32);
        section.put_u32(data_entry + 8, 0);
        section.put_u32(data_entry + 12, 0);
        relocations.push(data_entry as u32);
    }
    (section.data, relocations)
}

fn build_coff_object(rsrc: &[u8], relocations: &[u32]) -> Vec<u8> {
    let (machine, reloc_type): (u16, u16) = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => (0x8664, 0x0003), // IMAGE_REL_AMD64_ADDR32NB
        Ok("x86") => (0x014C, 0x0007),    // IMAGE_REL_I386_DIR32NB
        Ok("aarch64") => (0xAA64, 0x0002), // IMAGE_REL_ARM64_ADDR32NB
        other => panic!("unsupported target architecture for resources: {other:?}"),
    };
    let mut raw = rsrc.to_vec();
    while !raw.len().is_multiple_of(4) {
        raw.push(0);
    }
    let raw_pointer = 60u32;
    let relocation_pointer = raw_pointer + raw.len() as u32;
    let relocation_bytes = (relocations.len() * 10) as u32;
    let symbol_pointer = relocation_pointer + relocation_bytes;

    let mut out = Vec::with_capacity(symbol_pointer as usize + 18 + 4);
    // IMAGE_FILE_HEADER
    out.extend_from_slice(&machine.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections
    out.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    out.extend_from_slice(&symbol_pointer.to_le_bytes()); // PointerToSymbolTable
    out.extend_from_slice(&1u32.to_le_bytes()); // NumberOfSymbols
    out.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    out.extend_from_slice(&0u16.to_le_bytes()); // Characteristics
    // IMAGE_SECTION_HEADER (.rsrc)
    out.extend_from_slice(b".rsrc\0\0\0");
    out.extend_from_slice(&(rsrc.len() as u32).to_le_bytes()); // VirtualSize
    out.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes()); // SizeOfRawData
    out.extend_from_slice(&raw_pointer.to_le_bytes()); // PointerToRawData
    out.extend_from_slice(&relocation_pointer.to_le_bytes()); // PointerToRelocations
    out.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    out.extend_from_slice(&(relocations.len() as u16).to_le_bytes()); // NumberOfRelocations
    out.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    out.extend_from_slice(&0x4030_0040u32.to_le_bytes()); // INITIALIZED_DATA | READ | ALIGN_4BYTES
    out.extend_from_slice(&raw);
    // Relocations: one ADDR32NB per IMAGE_RESOURCE_DATA_ENTRY.OffsetToData.
    for &entry_offset in relocations {
        out.extend_from_slice(&entry_offset.to_le_bytes()); // VirtualAddress
        out.extend_from_slice(&0u32.to_le_bytes()); // SymbolTableIndex (section symbol)
        out.extend_from_slice(&reloc_type.to_le_bytes()); // Type
    }
    // Symbol table: one static section symbol for `.rsrc`.
    out.extend_from_slice(b".rsrc\0\0\0");
    out.extend_from_slice(&0u32.to_le_bytes()); // Value
    out.extend_from_slice(&1i16.to_le_bytes()); // SectionNumber
    out.extend_from_slice(&0u16.to_le_bytes()); // Type
    out.push(3); // IMAGE_SYM_CLASS_STATIC
    out.push(0); // NumberOfAuxSymbols
    // String table (empty).
    out.extend_from_slice(&4u32.to_le_bytes());
    out
}
