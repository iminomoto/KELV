//! Minimal WinUSB client using SetupAPI + the in-box Windows WinUSB driver.

use std::ffi::c_void;
use std::io;
use std::ptr;
use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Devices::Usb::{
    WinUsb_Free, WinUsb_Initialize, WinUsb_SetPowerPolicy, WinUsb_WritePipe,
    WINUSB_INTERFACE_HANDLE,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

const INTERFACE_GUID: GUID = GUID::from_u128(0x13eb360b_bc1e_46cb_ac8b_ef3da47b4062);
const MAX_CHUNK: usize = 0x10000;
const DEVICE_IDLE_ENABLE: u32 = 1;

pub struct WinUsbDevice {
    handle: HANDLE,
    interface: WINUSB_INTERFACE_HANDLE,
    overlapped: bool,
}

impl WinUsbDevice {
    pub fn open() -> io::Result<Self> {
        let path = find_device_path().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "LM-Series WinUSB device not found")
        })?;
        let path = wide(&path);
        let attempts = [
            (FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_FLAG_OVERLAPPED),
            (FILE_SHARE_READ | FILE_SHARE_WRITE, 0),
            (0, FILE_FLAG_OVERLAPPED),
            (0, 0),
        ];

        unsafe {
            for (share, flags) in attempts {
                let handle = CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    share,
                    ptr::null(),
                    OPEN_EXISTING,
                    flags,
                    ptr::null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    continue;
                }

                let mut interface = ptr::null_mut();
                if WinUsb_Initialize(handle, &mut interface) == 0 {
                    CloseHandle(handle);
                    continue;
                }

                // Prevent selective suspend during quiet zen/paused periods.
                let idle_disabled = 0u32;
                WinUsb_SetPowerPolicy(
                    interface,
                    DEVICE_IDLE_ENABLE,
                    std::mem::size_of::<u32>() as u32,
                    &idle_disabled as *const u32 as *const c_void,
                );

                return Ok(Self {
                    handle,
                    interface,
                    overlapped: flags & FILE_FLAG_OVERLAPPED != 0,
                });
            }
        }

        Err(last_error())
    }

    pub fn write(&self, pipe: u8, bytes: &[u8]) -> io::Result<()> {
        for chunk in bytes.chunks(MAX_CHUNK) {
            self.write_chunk(pipe, chunk)?;
        }
        Ok(())
    }

    fn write_chunk(&self, pipe: u8, bytes: &[u8]) -> io::Result<()> {
        unsafe {
            let mut transferred = 0u32;
            if !self.overlapped {
                if WinUsb_WritePipe(
                    self.interface,
                    pipe,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    &mut transferred,
                    ptr::null(),
                ) == 0
                {
                    return Err(last_error());
                }
            } else {
                let overlapped: OVERLAPPED = std::mem::zeroed();
                let completed = WinUsb_WritePipe(
                    self.interface,
                    pipe,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    &mut transferred,
                    &overlapped,
                ) != 0;

                if !completed {
                    let error = GetLastError();
                    if error != ERROR_IO_PENDING {
                        return Err(io::Error::from_raw_os_error(error as i32));
                    }
                    if WaitForSingleObject(self.handle, INFINITE) != WAIT_OBJECT_0 {
                        return Err(last_error());
                    }
                    if GetOverlappedResult(self.handle, &overlapped, &mut transferred, 1) == 0 {
                        return Err(last_error());
                    }
                }
            }

            if transferred == bytes.len() as u32 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    format!("short WinUSB write: {transferred}/{} bytes", bytes.len()),
                ))
            }
        }
    }
}

impl Drop for WinUsbDevice {
    fn drop(&mut self) {
        unsafe {
            if !self.interface.is_null() {
                WinUsb_Free(self.interface);
                self.interface = ptr::null_mut();
            }
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                CloseHandle(self.handle);
                self.handle = ptr::null_mut();
            }
        }
    }
}

/// Enumerates the vendor interface without opening it, so this is safe to use
/// in `--self-test` while another application owns the panel stream.
pub fn find_device_path() -> Option<String> {
    unsafe {
        let set = SetupDiGetClassDevsW(
            &INTERFACE_GUID,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == 0 || set == -1 {
            return None;
        }
        let result = find_in_set(set);
        SetupDiDestroyDeviceInfoList(set);
        result
    }
}

unsafe fn find_in_set(set: HDEVINFO) -> Option<String> {
    let mut interface_data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
    interface_data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;

    for index in 0.. {
        if SetupDiEnumDeviceInterfaces(
            set,
            ptr::null(),
            &INTERFACE_GUID,
            index,
            &mut interface_data,
        ) == 0
        {
            break;
        }

        let mut required = 0u32;
        SetupDiGetDeviceInterfaceDetailW(
            set,
            &interface_data,
            ptr::null_mut(),
            0,
            &mut required,
            ptr::null_mut(),
        );
        if required == 0 {
            required = 512;
        }

        // cbSize is 8 on x64/6 on x86; DevicePath still starts at byte 4.
        let cb_size = if std::mem::size_of::<usize>() == 8 {
            8usize
        } else {
            6
        };
        let mut buffer = vec![0u8; required as usize + cb_size];
        buffer[..4].copy_from_slice(&(cb_size as u32).to_le_bytes());

        if SetupDiGetDeviceInterfaceDetailW(
            set,
            &interface_data,
            buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W,
            buffer.len() as u32,
            ptr::null_mut(),
            ptr::null_mut(),
        ) == 0
        {
            continue;
        }

        let path = buffer.as_ptr().add(4) as *const u16;
        let mut length = 0usize;
        while *path.add(length) != 0 {
            length += 1;
        }
        let path = String::from_utf16_lossy(std::slice::from_raw_parts(path, length));
        if !path.is_empty() {
            return Some(path);
        }
    }
    None
}

fn last_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
