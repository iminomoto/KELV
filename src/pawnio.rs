//! Signed PawnIO driver client, LGPL-2.1 CPU module loader
//! (`AMDFamily17.bin` for AMD SMN, `IntelMSR.bin` for Intel MSRs), and
//! silent verified installer (`PawnIO_setup.exe -install -silent`).
//!
//! PawnIO (`namazso.PawnIO`) is a Microsoft-signed, HVCI-compatible kernel
//! driver that executes signed Pawn bytecode modules rather than exposing
//! arbitrary raw hardware access. `KELV` never embeds `PawnIO.sys` or
//! `PawnIO_setup.exe`; it opens an already-installed PawnIO device or, when
//! missing during deploy (`kelv` auto-deploy or `--install`) or at installed
//! tray startup, downloads the official signed setup executable over HTTPS,
//! verifies its Authenticode signature and `namazso` publisher identity, and
//! installs it silently. The tray retries the install at most once per
//! process; the release build runs elevated via its manifest.

use crate::{deploy, logging};
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_DOES_NOT_EXIST, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::Security::Cryptography::{
    CertCloseStore, CertFindCertificateInStore, CertFreeCertificateContext, CertGetNameStringW,
    CryptMsgClose, CryptMsgGetParam, CryptQueryObject, CERT_FIND_SUBJECT_CERT, CERT_INFO,
    CERT_NAME_ATTR_TYPE, CERT_NAME_SIMPLE_DISPLAY_TYPE,
    CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_FLAG_BINARY,
    CERT_QUERY_OBJECT_FILE, CMSG_SIGNER_INFO, CMSG_SIGNER_INFO_PARAM, HCERTSTORE,
    PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
};
use windows_sys::Win32::Security::WinTrust::{
    WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4, WTD_REVOKE_WHOLECHAIN,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UICONTEXT_EXECUTE, WTD_UI_NONE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_WOW64_64KEY,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, StartServiceW,
    SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START, SERVICE_STATUS, SERVICE_STOPPED,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, CreateProcessW, GetExitCodeProcess, ReleaseMutex, TerminateProcess,
    WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};

const DEVICE_PATHS: [&str; 2] = [r"\\?\GLOBALROOT\Device\PawnIO", r"\\.\PawnIO"];
const SERVICE_NAME: &str = "PawnIO";
const PNP_ENUM_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Enum\ROOT\PAWNIO";
const UNINSTALL_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO";
const PCI_MUTEX_NAME: &str = r"Global\Access_PCI";

const SETUP_HOST: &str = "github.com";
const SETUP_PATH: &str = "/namazso/PawnIO.Setup/releases/latest/download/PawnIO_setup.exe";
const MAX_SETUP_BYTES: usize = 32 * 1024 * 1024;
const SETUP_TIMEOUT: Duration = Duration::from_secs(90);
const EXPECTED_SIGNER: &str = "namazso";

const AMD_FAMILY17_BYTES: &[u8] = include_bytes!("../drivers/AMDFamily17.bin");
const INTEL_MSR_BYTES: &[u8] = include_bytes!("../drivers/IntelMSR.bin");
const AMD_FAMILY17_SHA256: [u8; 32] = [
    0xda, 0xe7, 0x46, 0x15, 0x76, 0x1b, 0x78, 0xbd, 0xf0, 0x64, 0xdf, 0xb3, 0xe1, 0x36, 0x25,
    0x2d, 0xdc, 0xc6, 0xfc, 0x72, 0x7d, 0x88, 0xf1, 0x47, 0x38, 0xd0, 0xe5, 0x80, 0x0d, 0x42,
    0x7a, 0x91,
];
const INTEL_MSR_SHA256: [u8; 32] = [
    0x30, 0xa5, 0xa3, 0x02, 0x28, 0x3d, 0xe1, 0xe0, 0x80, 0xdf, 0xee, 0x99, 0xe6, 0x86, 0xec,
    0xa9, 0x1d, 0x7e, 0x53, 0xe9, 0x11, 0x09, 0x5c, 0xb9, 0x1a, 0x32, 0x0f, 0xb9, 0x61, 0xf1,
    0xce, 0x12,
];
const FN_NAME_LENGTH: usize = 32;

/// Signed PawnIO bytecode modules bundled with KELV. Only the module
/// matching the detected CPU vendor is ever extracted or loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuModule {
    AmdFamily17,
    IntelMsr,
}

impl CpuModule {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::AmdFamily17 => "AMDFamily17.bin",
            Self::IntelMsr => "IntelMSR.bin",
        }
    }

    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::AmdFamily17 => AMD_FAMILY17_BYTES,
            Self::IntelMsr => INTEL_MSR_BYTES,
        }
    }

    pub fn expected_sha256(self) -> &'static [u8; 32] {
        match self {
            Self::AmdFamily17 => &AMD_FAMILY17_SHA256,
            Self::IntelMsr => &INTEL_MSR_SHA256,
        }
    }

    fn matches_bundled(self, bytes: &[u8]) -> bool {
        bytes.len() == self.bytes().len()
            && sha256_digest(bytes) == *self.expected_sha256()
    }
}

const PIO_DEVICE_TYPE: u32 = 41_394;
const METHOD_BUFFERED: u32 = 0;
const FILE_ANY_ACCESS: u32 = 0;

const IOCTL_PIO_LOAD_BINARY: u32 = ctl_code(PIO_DEVICE_TYPE, 0x821);
const IOCTL_PIO_EXECUTE_FN: u32 = ctl_code(PIO_DEVICE_TYPE, 0x841);
const IOCTL_PIO_VERSION: u32 = ctl_code(PIO_DEVICE_TYPE, 0x861);

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;
const GENERIC_READ_WRITE: u32 = 0xC000_0000;

static INSTALL_ATTEMPTED: AtomicBool = AtomicBool::new(false);

const fn ctl_code(device_type: u32, function: u32) -> u32 {
    (device_type << 16) | (FILE_ANY_ACCESS << 14) | (function << 2) | METHOD_BUFFERED
}

pub fn module_dir() -> Option<PathBuf> {
    deploy::app_root_dir()
        .or_else(|| Some(logging::directory()))
        .map(|root| root.join("modules"))
}

pub fn module_path(module: CpuModule) -> Option<PathBuf> {
    module_dir().map(|dir| dir.join(module.file_name()))
}

/// Loads a signed CPU module, using a persisted copy in
/// `%LOCALAPPDATA%\KELV\modules\<module>` only when it is non-empty and
/// byte-identical to the embedded signed release module (size and SHA-256
/// pinned above). There is no user-supplied override: empty, stale, truncated,
/// or modified copies are rejected and, when `persist_if_missing` is true,
/// replaced with the embedded verified bytes. Read-only callers always use the
/// verified in-memory copy without writing.
pub fn load_module(module: CpuModule, persist_if_missing: bool) -> Vec<u8> {
    let Some(path) = module_path(module) else {
        return module.bytes().to_vec();
    };
    load_module_at(&path, module, persist_if_missing, &mut |message| {
        logging::install(message);
    })
}

fn load_module_at(
    path: &Path,
    module: CpuModule,
    persist_if_missing: bool,
    log: &mut dyn FnMut(&str),
) -> Vec<u8> {
    let bundled = module.bytes();
    match fs::read(path) {
        Ok(existing) => {
            if module.matches_bundled(&existing) {
                return existing;
            }
            let reason = if existing.is_empty() {
                "is empty".to_owned()
            } else if existing.len() != bundled.len() {
                format!(
                    "has size {} bytes (expected {})",
                    existing.len(),
                    bundled.len()
                )
            } else {
                "failed SHA-256 integrity check (hash mismatch)".to_owned()
            };
            log(&format!(
                "pawnio: warning: {} at {} {}; ignoring and using bundled module",
                module.file_name(),
                path.display(),
                reason
            ));
            if persist_if_missing {
                restore_bundled_module(path, module, log);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if persist_if_missing {
                log(&format!(
                    "pawnio: warning: {} is missing at {}; extracting bundled module",
                    module.file_name(),
                    path.display()
                ));
                restore_bundled_module(path, module, log);
            }
        }
        Err(error) => {
            log(&format!(
                "pawnio: warning: failed to read {} at {}: {error}; using bundled module",
                module.file_name(),
                path.display()
            ));
            if persist_if_missing {
                restore_bundled_module(path, module, log);
            }
        }
    }
    bundled.to_vec()
}

fn restore_bundled_module(path: &Path, module: CpuModule, log: &mut dyn FnMut(&str)) {
    if let Some(parent) = path.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            log(&format!(
                "pawnio: error: cannot create module directory {}: {error}",
                parent.display()
            ));
            return;
        }
    }
    match fs::write(path, module.bytes()) {
        Ok(()) => log(&format!(
            "pawnio: restored verified {} at {}",
            module.file_name(),
            path.display()
        )),
        Err(error) => log(&format!(
            "pawnio: error: failed to persist verified {} at {}: {error}",
            module.file_name(),
            path.display()
        )),
    }
}

/// Minimal SHA-256 (FIPS 180-4) used to verify persisted CPU modules against
/// the embedded signed release bytes without adding a crate dependency.
fn sha256_digest(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    let mut digest = [0u8; 32];
    for (chunk, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *chunk = word.to_be_bytes();
    }
    digest
}

/// Checks whether PawnIO is genuinely usable on the system.
///
/// Uninstalling PawnIO deletes `Enum\ROOT\PAWNIO` and `Uninstall\PawnIO` while
/// Windows often leaves the `Services\PawnIO` registry key behind, so service
/// existence alone is not enough to consider PawnIO installed.
pub fn is_installed() -> bool {
    match open_device() {
        Ok(handle) => {
            unsafe { CloseHandle(handle) };
            return true;
        }
        Err(ERROR_ACCESS_DENIED) => return true,
        Err(_) => {}
    }
    pnp_device_exists() && (uninstall_version().is_some() || service_exists())
}

pub fn installed_version_string() -> Option<String> {
    uninstall_version()
}

/// Installs PawnIO silently if missing on an elevated process. Called during
/// deploy (`kelv` auto-deploy and `--install`), and once from tray sensor
/// initialization only if the driver is still missing (the installed release
/// runs elevated via its manifest). Returns a descriptive error if offline,
/// unelevated, already attempted in this process, or signature verification
/// fails.
pub fn ensure_installed() -> Result<(), String> {
    if is_installed() {
        return Ok(());
    }
    if !can_manage_services() {
        return Err("administrator required to install PawnIO".to_owned());
    }
    if INSTALL_ATTEMPTED.swap(true, Ordering::AcqRel) {
        return Err("PawnIO installation already attempted in this session".to_owned());
    }
    install_silently()
}

pub struct PawnIo {
    device: HANDLE,
    pci_mutex: HANDLE,
    version: Option<u32>,
    display_version: Option<String>,
}

impl PawnIo {
    pub fn open_cpu(module: CpuModule, allow_install: bool) -> Result<Self, String> {
        let device = match open_or_start_device() {
            Ok(Some(handle)) => handle,
            Ok(None) => {
                if !allow_install {
                    return Err("PawnIO driver is not installed".to_owned());
                }
                ensure_installed()?;
                open_after_ready(10, Duration::from_millis(100))?.ok_or_else(|| {
                    "PawnIO device did not appear after silent installation".to_owned()
                })?
            }
            Err(error) => return Err(error),
        };

        let mut driver = Self {
            device,
            pci_mutex: create_pci_mutex(),
            version: None,
            display_version: uninstall_version(),
        };
        driver.version = driver.query_driver_version();

        let blob = load_module(module, allow_install);
        driver.load_binary(&blob, module.file_name())?;
        Ok(driver)
    }

    pub fn version_label(&self) -> String {
        if let Some(version) = self.version {
            format!(
                "PawnIO {}.{}.{}",
                (version >> 16) & 0xFF,
                (version >> 8) & 0xFF,
                version & 0xFF
            )
        } else if let Some(display) = &self.display_version {
            format!("PawnIO {display}")
        } else {
            "PawnIO".to_owned()
        }
    }

    pub fn read_smn(&self, offset: u32) -> Option<u32> {
        let _guard = MutexGuard::acquire(self.pci_mutex)?;
        let input = encode_execute_input("ioctl_read_smn", &[u64::from(offset)])?;
        self.execute(&input, 4).map(|value| value as u32)
    }

    pub fn read_msr(&self, msr: u32) -> Option<u64> {
        let _guard = MutexGuard::acquire(self.pci_mutex)?;
        let input = encode_execute_input("ioctl_read_msr", &[u64::from(msr)])?;
        self.execute(&input, 8)
    }

    fn execute(&self, input: &[u8], minimum_returned: u32) -> Option<u64> {
        let mut output = 0u64;
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.device,
                IOCTL_PIO_EXECUTE_FN,
                input.as_ptr().cast::<c_void>(),
                input.len() as u32,
                (&mut output as *mut u64).cast::<c_void>(),
                std::mem::size_of::<u64>() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        (ok != 0 && returned >= minimum_returned).then_some(output)
    }

    fn load_binary(&self, blob: &[u8], file_name: &str) -> Result<(), String> {
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.device,
                IOCTL_PIO_LOAD_BINARY,
                blob.as_ptr().cast::<c_void>(),
                blob.len() as u32,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(format!(
                "PawnIO rejected {file_name} (error {})",
                unsafe { GetLastError() }
            ));
        }
        Ok(())
    }

    fn query_driver_version(&self) -> Option<u32> {
        let mut version = 0u32;
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.device,
                IOCTL_PIO_VERSION,
                ptr::null(),
                0,
                (&mut version as *mut u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        (ok != 0 && returned == 4).then_some(version)
    }
}

impl Drop for PawnIo {
    fn drop(&mut self) {
        unsafe {
            if !self.pci_mutex.is_null() {
                CloseHandle(self.pci_mutex);
                self.pci_mutex = ptr::null_mut();
            }
            if !self.device.is_null() && self.device != INVALID_HANDLE_VALUE {
                CloseHandle(self.device);
                self.device = ptr::null_mut();
            }
        }
    }
}

struct MutexGuard(HANDLE);

impl MutexGuard {
    fn acquire(mutex: HANDLE) -> Option<Self> {
        if mutex.is_null() {
            return Some(Self(ptr::null_mut()));
        }
        let wait = unsafe { WaitForSingleObject(mutex, 100) };
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            Some(Self(mutex))
        } else {
            None
        }
    }
}

impl Drop for MutexGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ReleaseMutex(self.0);
            }
        }
    }
}

fn create_pci_mutex() -> HANDLE {
    let name = wide(PCI_MUTEX_NAME);
    unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) }
}

fn encode_execute_input(name: &str, args: &[u64]) -> Option<Vec<u8>> {
    if name.len() >= FN_NAME_LENGTH {
        return None;
    }
    let mut buffer = Vec::with_capacity(FN_NAME_LENGTH + args.len() * 8);
    buffer.extend_from_slice(name.as_bytes());
    buffer.resize(FN_NAME_LENGTH, 0);
    for &arg in args {
        buffer.extend_from_slice(&arg.to_le_bytes());
    }
    Some(buffer)
}

fn open_device() -> Result<HANDLE, u32> {
    let mut last_error = 0u32;
    for path in DEVICE_PATHS {
        let wide_path = wide(path);
        let handle = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                GENERIC_READ_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
            return Ok(handle);
        }
        let error = unsafe { GetLastError() };
        if error == ERROR_ACCESS_DENIED {
            return Err(error);
        }
        last_error = error;
    }
    Err(last_error)
}

fn open_or_start_device() -> Result<Option<HANDLE>, String> {
    open_after_ready(1, Duration::ZERO)
}

fn open_after_ready(device_retries: usize, retry_delay: Duration) -> Result<Option<HANDLE>, String> {
    match open_device() {
        Ok(handle) => return Ok(Some(handle)),
        Err(ERROR_ACCESS_DENIED) => {
            return Err("administrator required to open PawnIO".to_owned());
        }
        Err(_) => {}
    }

    match start_existing_service()? {
        ServiceState::Missing => Ok(None),
        ServiceState::Ready => {
            let mut last_error = 0u32;
            let attempts = device_retries.max(5);
            for attempt in 0..attempts {
                match open_device() {
                    Ok(handle) => return Ok(Some(handle)),
                    Err(ERROR_ACCESS_DENIED) => {
                        return Err("administrator required to open PawnIO".to_owned());
                    }
                    Err(error @ (ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)) => {
                        last_error = error;
                        if attempt + 1 < attempts {
                            std::thread::sleep(if retry_delay.is_zero() {
                                Duration::from_millis(100)
                            } else {
                                retry_delay
                            });
                        }
                    }
                    Err(error) => {
                        return Err(format!(
                            "PawnIO is installed but device failed to open (error {error})"
                        ));
                    }
                }
            }
            if uninstall_version().is_none() || !pnp_device_exists() {
                return Ok(None);
            }
            Err(format!(
                "PawnIO is installed but device failed to open (error {last_error})"
            ))
        }
    }
}

enum ServiceState {
    Missing,
    Ready,
}

fn pnp_device_exists() -> bool {
    unsafe {
        let subkey = wide(PNP_ENUM_SUBKEY);
        let mut key: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return false;
        }
        let mut subkeys = 0u32;
        let ok = RegQueryInfoKeyW(
            key,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
            &mut subkeys,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        ) == 0;
        RegCloseKey(key);
        ok && subkeys > 0
    }
}

fn service_exists() -> bool {
    unsafe {
        let manager = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            return false;
        }
        let name = wide(SERVICE_NAME);
        let service = OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS);
        let exists = !service.is_null();
        if exists {
            CloseServiceHandle(service);
        }
        CloseServiceHandle(manager);
        exists
    }
}

fn can_manage_services() -> bool {
    unsafe {
        let manager = OpenSCManagerW(
            ptr::null(),
            ptr::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
        );
        if manager.is_null() {
            false
        } else {
            CloseServiceHandle(manager);
            true
        }
    }
}

fn start_existing_service() -> Result<ServiceState, String> {
    if !pnp_device_exists() {
        return Ok(ServiceState::Missing);
    }
    unsafe {
        let manager = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            let error = GetLastError();
            if uninstall_version().is_some() {
                return Err(format!(
                    "administrator required to start PawnIO (OpenSCManager error {error})"
                ));
            }
            return Ok(ServiceState::Missing);
        }
        let name = wide(SERVICE_NAME);
        let mut service = OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS | SERVICE_START);
        if service.is_null() {
            let error = GetLastError();
            if error == ERROR_ACCESS_DENIED {
                service = OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS);
                if !service.is_null() {
                    CloseServiceHandle(service);
                    CloseServiceHandle(manager);
                    return Err("administrator required to start PawnIO".to_owned());
                }
            }
            CloseServiceHandle(manager);
            if error == ERROR_SERVICE_DOES_NOT_EXIST {
                return Ok(ServiceState::Missing);
            }
            if error == ERROR_ACCESS_DENIED && uninstall_version().is_some() {
                return Err("administrator required to start PawnIO".to_owned());
            }
            return Ok(ServiceState::Missing);
        }

        let mut status: SERVICE_STATUS = std::mem::zeroed();
        if QueryServiceStatus(service, &mut status) != 0 && status.dwCurrentState == SERVICE_STOPPED
        {
            if StartServiceW(service, 0, ptr::null()) == 0 {
                let error = GetLastError();
                if error != ERROR_SERVICE_ALREADY_RUNNING {
                    CloseServiceHandle(service);
                    CloseServiceHandle(manager);
                    return Err(format!("StartServiceW(PawnIO) failed (error {error})"));
                }
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if QueryServiceStatus(service, &mut status) == 0
                    || status.dwCurrentState == SERVICE_RUNNING
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        CloseServiceHandle(service);
        CloseServiceHandle(manager);
        Ok(ServiceState::Ready)
    }
}

fn uninstall_version() -> Option<String> {
    unsafe {
        let subkey = wide(UNINSTALL_SUBKEY);
        let mut key: HKEY = ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        ) != 0
        {
            return None;
        }
        let value_name = wide("DisplayVersion");
        let mut size = 0u32;
        let query = RegQueryValueExW(
            key,
            value_name.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size,
        );
        let version = if query == 0 && (2..=512).contains(&size) {
            let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
            let mut actual = (buffer.len() * 2) as u32;
            if RegQueryValueExW(
                key,
                value_name.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                buffer.as_mut_ptr().cast::<u8>(),
                &mut actual,
            ) == 0
            {
                let units = (actual as usize / 2).min(buffer.len());
                let end = buffer[..units]
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(units);
                let text = String::from_utf16_lossy(&buffer[..end]).trim().to_owned();
                (!text.is_empty()).then_some(text)
            } else {
                None
            }
        } else {
            None
        };
        RegCloseKey(key);
        version
    }
}

fn install_silently() -> Result<(), String> {
    let dir = logging::temp_directory();
    fs::create_dir_all(&dir)
        .map_err(|error| format!("create {} for PawnIO setup: {error}", dir.display()))?;
    let installer_path = dir.join(format!("PawnIO_setup-{}.exe", std::process::id()));

    struct TempCleanup<'a>(&'a Path);
    impl Drop for TempCleanup<'_> {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0);
            logging::cleanup_empty_temp_directory();
        }
    }
    let _cleanup = TempCleanup(&installer_path);

    logging::install("pawnio: not installed; downloading official PawnIO_setup.exe");
    if let Err(error) = download_https(SETUP_HOST, SETUP_PATH, &installer_path) {
        let message = format!("pawnio: download failed: {error}");
        logging::install(&message);
        return Err(error);
    }

    if let Err(error) = verify_setup_signature(&installer_path) {
        let message = format!("pawnio: signature verification failed: {error}");
        logging::install(&message);
        return Err(error);
    }

    logging::install("pawnio: signature verified (namazso); running silent install");
    let code = match run_silent_setup(&installer_path) {
        Ok(code) => code,
        Err(error) => {
            logging::install(&format!("pawnio: silent install failed to run: {error}"));
            return Err(error);
        }
    };

    if code == 0 {
        logging::install("pawnio: installed silently");
        Ok(())
    } else if code == ERROR_SUCCESS_REBOOT_REQUIRED {
        let message = "PawnIO installed, but a Windows reboot is required before it can start";
        logging::install(&format!("pawnio: {message}"));
        Err(message.to_owned())
    } else {
        let message = format!("PawnIO_setup.exe exited with code {code}");
        logging::install(&format!("pawnio: {message}"));
        Err(message)
    }
}

/// Pure WinHTTP status check: only a final 200 response body is accepted.
fn validate_http_status(status_code: u32) -> Result<(), String> {
    if status_code == 200 {
        Ok(())
    } else {
        Err(format!("HTTP {status_code} downloading PawnIO_setup.exe"))
    }
}

struct HttpHandle(*mut c_void);

impl Drop for HttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn download_https(host: &str, path: &str, destination: &Path) -> Result<(), String> {
    unsafe {
        let agent = wide("KELV");
        let session = HttpHandle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(format!("WinHttpOpen failed (error {})", GetLastError()));
        }

        let host_w = wide(host);
        let connect = HttpHandle(WinHttpConnect(session.0, host_w.as_ptr(), 443, 0));
        if connect.0.is_null() {
            return Err(format!("WinHttpConnect failed (error {})", GetLastError()));
        }

        let verb = wide("GET");
        let path_w = wide(path);
        let request = HttpHandle(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(format!(
                "WinHttpOpenRequest failed (error {})",
                GetLastError()
            ));
        }

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&policy as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );

        if WinHttpSendRequest(request.0, ptr::null(), 0, ptr::null(), 0, 0, 0) == 0 {
            return Err(format!(
                "WinHttpSendRequest failed (error {})",
                GetLastError()
            ));
        }
        if WinHttpReceiveResponse(request.0, ptr::null_mut()) == 0 {
            return Err(format!(
                "WinHttpReceiveResponse failed (error {})",
                GetLastError()
            ));
        }

        let mut status_code = 0u32;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut status_code as *mut u32).cast::<c_void>(),
            &mut status_size,
            ptr::null_mut(),
        ) == 0
        {
            return Err(format!(
                "WinHttpQueryHeaders failed (error {})",
                GetLastError()
            ));
        }
        validate_http_status(status_code)?;

        let mut file = fs::File::create(destination)
            .map_err(|error| format!("create {}: {error}", destination.display()))?;
        let mut total = 0usize;
        let mut buffer = [0u8; 16 * 1024];
        loop {
            let mut available = 0u32;
            if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                return Err(format!(
                    "WinHttpQueryDataAvailable failed (error {})",
                    GetLastError()
                ));
            }
            if available == 0 {
                break;
            }
            let to_read = (available as usize).min(buffer.len()) as u32;
            let mut read = 0u32;
            if WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut read,
            ) == 0
            {
                return Err(format!("WinHttpReadData failed (error {})", GetLastError()));
            }
            if read == 0 {
                break;
            }
            total = total.saturating_add(read as usize);
            if total > MAX_SETUP_BYTES {
                return Err("PawnIO_setup.exe exceeded 32 MiB safety limit".to_owned());
            }
            file.write_all(&buffer[..read as usize])
                .map_err(|error| format!("write {}: {error}", destination.display()))?;
        }
        if total < 64 * 1024 {
            return Err(format!(
                "downloaded PawnIO_setup.exe unexpectedly small ({total} bytes)"
            ));
        }
        Ok(())
    }
}

/// Verifies both the OS Authenticode trust chain (`WinVerifyTrust`) and that
/// the embedded signing certificate belongs to `namazso`.
pub fn verify_setup_signature(path: &Path) -> Result<(), String> {
    let (common_name, organization) = signer_identity(path)?;
    let matches_cn = common_name.eq_ignore_ascii_case("namazso.eu")
        || common_name.eq_ignore_ascii_case(EXPECTED_SIGNER);
    let matches_org = organization
        .as_deref()
        .is_some_and(|org| org.eq_ignore_ascii_case(EXPECTED_SIGNER));
    if !matches_cn || !matches_org {
        return Err(format!(
            "unexpected Authenticode signer (CN='{common_name}', O='{}')",
            organization.as_deref().unwrap_or("")
        ));
    }

    let wide_path = wide_path(path);
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide_path.as_ptr(),
        hFile: ptr::null_mut(),
        pgKnownSubject: ptr::null_mut(),
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        pPolicyCallbackData: ptr::null_mut(),
        pSIPClientData: ptr::null_mut(),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        hWVTStateData: ptr::null_mut(),
        pwszURLReference: ptr::null_mut(),
        dwProvFlags: WTD_DISABLE_MD2_MD4,
        dwUIContext: WTD_UICONTEXT_EXECUTE,
        pSignatureSettings: ptr::null_mut(),
    };

    let status = unsafe {
        WinVerifyTrust(
            ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        )
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        WinVerifyTrust(
            ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        );
    }

    if status != 0 {
        return Err(format!("WinVerifyTrust failed (0x{:08X})", status as u32));
    }
    Ok(())
}

fn signer_identity(path: &Path) -> Result<(String, Option<String>), String> {
    unsafe {
        let wide_path = wide_path(path);
        let mut encoding = 0u32;
        let mut content_type = 0u32;
        let mut format_type = 0u32;
        let mut store: HCERTSTORE = ptr::null_mut();
        let mut msg: *mut c_void = ptr::null_mut();

        let ok = CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            wide_path.as_ptr().cast::<c_void>(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            &mut encoding,
            &mut content_type,
            &mut format_type,
            &mut store,
            &mut msg,
            ptr::null_mut(),
        );
        if ok == 0 || store.is_null() || msg.is_null() {
            if !msg.is_null() {
                CryptMsgClose(msg);
            }
            if !store.is_null() {
                CertCloseStore(store, 0);
            }
            return Err(format!(
                "missing Authenticode signature (error {})",
                GetLastError()
            ));
        }

        let result = (|| {
            let mut size = 0u32;
            if CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, ptr::null_mut(), &mut size) == 0
                || size < std::mem::size_of::<CMSG_SIGNER_INFO>() as u32
            {
                return Err(format!(
                    "CryptMsgGetParam(size) failed (error {})",
                    GetLastError()
                ));
            }
            let mut buffer = vec![0u8; size as usize];
            if CryptMsgGetParam(
                msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                buffer.as_mut_ptr().cast::<c_void>(),
                &mut size,
            ) == 0
            {
                return Err(format!(
                    "CryptMsgGetParam failed (error {})",
                    GetLastError()
                ));
            }

            let signer_info = &*(buffer.as_ptr().cast::<CMSG_SIGNER_INFO>());
            let mut cert_info: CERT_INFO = std::mem::zeroed();
            cert_info.Issuer = signer_info.Issuer;
            cert_info.SerialNumber = signer_info.SerialNumber;

            let cert = CertFindCertificateInStore(
                store,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                0,
                CERT_FIND_SUBJECT_CERT,
                (&cert_info as *const CERT_INFO).cast::<c_void>(),
                ptr::null(),
            );
            if cert.is_null() {
                return Err(format!(
                    "signer certificate not found (error {})",
                    GetLastError()
                ));
            }

            let read_name = |name_type: u32, param: *const c_void| -> Option<String> {
                let mut name_buf = [0u16; 256];
                let chars = CertGetNameStringW(
                    cert,
                    name_type,
                    0,
                    param,
                    name_buf.as_mut_ptr(),
                    name_buf.len() as u32,
                );
                if chars <= 1 {
                    return None;
                }
                let len = (chars as usize - 1).min(name_buf.len());
                Some(String::from_utf16_lossy(&name_buf[..len]))
            };

            let common_name = read_name(CERT_NAME_SIMPLE_DISPLAY_TYPE, ptr::null());
            let org_oid = b"2.5.4.10\0";
            let organization = read_name(CERT_NAME_ATTR_TYPE, org_oid.as_ptr().cast::<c_void>());
            CertFreeCertificateContext(cert);

            let common_name = common_name
                .ok_or_else(|| "signer certificate has empty display name".to_owned())?;
            Ok((common_name, organization))
        })();

        CryptMsgClose(msg);
        CertCloseStore(store, 0);
        result
    }
}

fn run_silent_setup(installer: &Path) -> Result<u32, String> {
    let mut line = format!("\"{}\" -install -silent", installer.display())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    unsafe {
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut process: PROCESS_INFORMATION = std::mem::zeroed();
        let created = CreateProcessW(
            ptr::null(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NO_WINDOW,
            ptr::null(),
            ptr::null(),
            &startup,
            &mut process,
        );
        if created == 0 {
            return Err(format!(
                "CreateProcessW(PawnIO_setup.exe) failed (error {})",
                GetLastError()
            ));
        }
        CloseHandle(process.hThread);
        let started = Instant::now();
        loop {
            let wait = WaitForSingleObject(process.hProcess, 100);
            if wait == WAIT_OBJECT_0 {
                let mut code = 0u32;
                GetExitCodeProcess(process.hProcess, &mut code);
                CloseHandle(process.hProcess);
                return Ok(code);
            }
            if wait != WAIT_TIMEOUT || started.elapsed() >= SETUP_TIMEOUT {
                TerminateProcess(process.hProcess, 1);
                WaitForSingleObject(process.hProcess, 2000);
                CloseHandle(process.hProcess);
                return Err("PawnIO_setup.exe timed out after 90 s".to_owned());
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_values_match_pawnio_header() {
        assert_eq!(IOCTL_PIO_LOAD_BINARY, 0xA1B2_2084);
        assert_eq!(IOCTL_PIO_EXECUTE_FN, 0xA1B2_2104);
        assert_eq!(IOCTL_PIO_VERSION, 0xA1B2_2184);
    }

    #[test]
    fn http_status_validation_accepts_only_ok() {
        assert_eq!(validate_http_status(200), Ok(()));
        let not_found = validate_http_status(404).unwrap_err();
        assert!(not_found.contains("HTTP 404"));
        assert!(not_found.contains("PawnIO_setup.exe"));
        let server_error = validate_http_status(503).unwrap_err();
        assert!(server_error.contains("HTTP 503"));
    }

    #[test]
    fn module_checksum_mismatch_is_rejected() {
        let original = CpuModule::IntelMsr.bytes();
        assert!(CpuModule::IntelMsr.matches_bundled(original));
        let mut tampered = original.to_vec();
        let midpoint = tampered.len() / 2;
        tampered[midpoint] ^= 0x01;
        assert!(!CpuModule::IntelMsr.matches_bundled(&tampered));
        assert!(!CpuModule::IntelMsr.matches_bundled(&original[..original.len() - 1]));
        // A valid-length rename of the other signed module must not pass.
        assert!(!CpuModule::AmdFamily17.matches_bundled(original));
    }

    #[test]
    fn embedded_cpu_modules_match_signed_release_hashes() {
        assert_eq!(CpuModule::AmdFamily17.file_name(), "AMDFamily17.bin");
        assert_eq!(CpuModule::IntelMsr.file_name(), "IntelMSR.bin");
        assert_eq!(CpuModule::AmdFamily17.bytes().len(), 10_652);
        assert_eq!(CpuModule::IntelMsr.bytes().len(), 5_452);
        assert_eq!(
            hex(&sha256_digest(CpuModule::AmdFamily17.bytes())),
            "dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91"
        );
        assert_eq!(
            hex(&sha256_digest(CpuModule::IntelMsr.bytes())),
            "30a5a302283de1e080dfee99e686eca91d7e53e911095cb91a320fb961f1ce12"
        );
        assert_eq!(
            CpuModule::AmdFamily17.expected_sha256(),
            &sha256_digest(CpuModule::AmdFamily17.bytes())
        );
        assert_eq!(
            CpuModule::IntelMsr.expected_sha256(),
            &sha256_digest(CpuModule::IntelMsr.bytes())
        );
    }

    #[test]
    fn execute_input_encodes_32_byte_name_and_u64_args_for_both_cpu_modules() {
        let smn = encode_execute_input("ioctl_read_smn", &[0x59800]).expect("encoded input");
        assert_eq!(smn.len(), 40);
        assert_eq!(&smn[..14], b"ioctl_read_smn");
        assert!(smn[14..32].iter().all(|&byte| byte == 0));
        assert_eq!(&smn[32..40], &0x59800u64.to_le_bytes());

        let msr = encode_execute_input("ioctl_read_msr", &[0x1A2]).expect("encoded input");
        assert_eq!(msr.len(), 40);
        assert_eq!(&msr[..14], b"ioctl_read_msr");
        assert!(msr[14..32].iter().all(|&byte| byte == 0));
        assert_eq!(&msr[32..40], &0x1A2u64.to_le_bytes());

        let long_name = "a".repeat(FN_NAME_LENGTH);
        assert!(encode_execute_input(&long_name, &[]).is_none());
    }

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        let mut text = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(text, "{byte:02x}");
        }
        text
    }

    fn temp_module_dir(label: &str) -> PathBuf {
        use std::sync::atomic::AtomicU64;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "KELV-pawnio-test-{}-{label}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn load_module_rejects_tampered_copy_and_restores_verified_bytes() {
        let dir = temp_module_dir("tampered");
        let path = dir.join(CpuModule::IntelMsr.file_name());
        fs::create_dir_all(&dir).expect("create temp dir");
        let mut tampered = CpuModule::IntelMsr.bytes().to_vec();
        let midpoint = tampered.len() / 2;
        tampered[midpoint] ^= 0xFF;
        fs::write(&path, &tampered).expect("write tampered module");

        let mut messages = Vec::new();
        let loaded = load_module_at(&path, CpuModule::IntelMsr, true, &mut |message| {
            messages.push(message.to_owned());
        });
        assert_eq!(loaded, CpuModule::IntelMsr.bytes());
        assert_eq!(fs::read(&path).expect("read restored module"), loaded);
        assert!(messages.iter().any(|message| message.contains("SHA-256")));
        assert!(messages.iter().any(|message| message.contains("restored verified")));

        // A read-only call must use the verified embedded bytes even if the
        // persisted copy is tampered, without writing to the directory.
        fs::write(&path, b"corrupt").expect("write corrupt module");
        let mut readonly_messages = Vec::new();
        let loaded = load_module_at(&path, CpuModule::IntelMsr, false, &mut |message| {
            readonly_messages.push(message.to_owned());
        });
        assert_eq!(loaded, CpuModule::IntelMsr.bytes());
        assert_eq!(fs::read(&path).expect("persisted copy untouched"), b"corrupt");
        assert!(readonly_messages
            .iter()
            .any(|message| message.contains("size")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_module_restores_missing_empty_and_accepts_verified_copies() {
        let dir = temp_module_dir("restore");
        let path = dir.join(CpuModule::AmdFamily17.file_name());

        let loaded = load_module_at(&path, CpuModule::AmdFamily17, true, &mut |_| {});
        assert_eq!(loaded, CpuModule::AmdFamily17.bytes());
        assert_eq!(fs::read(&path).expect("persisted module"), loaded);

        // The verified persisted copy is accepted without rewriting.
        let before = fs::metadata(&path).and_then(|meta| meta.modified()).ok();
        let loaded = load_module_at(&path, CpuModule::AmdFamily17, true, &mut |_| {});
        assert_eq!(loaded, CpuModule::AmdFamily17.bytes());
        let after = fs::metadata(&path).and_then(|meta| meta.modified()).ok();
        assert_eq!(before, after);

        // An empty file is rejected and replaced.
        fs::write(&path, b"").expect("write empty module");
        let mut messages = Vec::new();
        let loaded = load_module_at(&path, CpuModule::AmdFamily17, true, &mut |message| {
            messages.push(message.to_owned());
        });
        assert_eq!(loaded, CpuModule::AmdFamily17.bytes());
        assert_eq!(fs::read(&path).expect("restored module"), loaded);
        assert!(messages.iter().any(|message| message.contains("empty")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsigned_executable_is_rejected_by_signature_check() {
        let exe = std::env::current_exe().expect("test exe path");
        assert!(verify_setup_signature(&exe).is_err());
    }

    #[test]
    #[ignore = "requires network access to download PawnIO_setup.exe from GitHub"]
    fn live_download_and_verify_pawnio_setup() {
        let path = std::env::temp_dir().join(format!("KELV-pawnio-test-{}.exe", std::process::id()));
        let download = download_https(SETUP_HOST, SETUP_PATH, &path);
        let verified = download.and_then(|()| verify_setup_signature(&path));
        let _ = fs::remove_file(&path);
        verified.expect("PawnIO_setup.exe download and Authenticode verification");
    }
}
