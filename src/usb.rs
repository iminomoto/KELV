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
    WinUsb_AbortPipe, WinUsb_Free, WinUsb_Initialize, WinUsb_SetPowerPolicy, WinUsb_WritePipe,
    WINUSB_INTERFACE_HANDLE,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_NO_MORE_ITEMS,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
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
        let path = match try_find_device_path() {
            Ok(Some(path)) => path,
            Ok(None) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "LM-Series WinUSB device not found",
                ))
            }
            Err(error) => return Err(error),
        };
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
                if WinUsb_SetPowerPolicy(
                    interface,
                    DEVICE_IDLE_ENABLE,
                    std::mem::size_of::<u32>() as u32,
                    &idle_disabled as *const u32 as *const c_void,
                ) == 0
                {
                    crate::logging::install(&format!(
                        "usb: WinUsb_SetPowerPolicy(DEVICE_IDLE_ENABLE=0) failed: {}",
                        last_error()
                    ));
                }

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
                let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
                if event.is_null() {
                    return Err(last_error());
                }
                let mut overlapped: OVERLAPPED = std::mem::zeroed();
                overlapped.hEvent = event;
                let completed = WinUsb_WritePipe(
                    self.interface,
                    pipe,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    &mut transferred,
                    &overlapped,
                ) != 0;

                let result = if !completed {
                    let error = GetLastError();
                    if error != ERROR_IO_PENDING {
                        Err(io::Error::from_raw_os_error(error as i32))
                    } else {
                        // Wait only on this transfer's dedicated event, then
                        // collect the overlapped result. Never wait on the
                        // device handle itself, which can stay signaled for
                        // unrelated state changes.
                        let wait = WaitForSingleObject(event, INFINITE);
                        if wait != 0 {
                            // Timed out or failed: cancel the pending I/O so
                            // the transfer buffer is not released while the
                            // kernel still owns it.
                            WinUsb_AbortPipe(self.interface, pipe);
                            Err(last_error())
                        } else if GetOverlappedResult(
                            self.handle,
                            &overlapped,
                            &mut transferred,
                            0,
                        ) == 0
                        {
                            Err(last_error())
                        } else {
                            Ok(())
                        }
                    }
                } else {
                    Ok(())
                };
                CloseHandle(event);
                result?;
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

/// Enumerates the vendor interface without opening it: `Ok(None)` means no
/// LM360 interface is present; `Err` reports a SetupAPI failure for the last
/// enumerated interface instead of pretending the device is absent.
pub fn try_find_device_path() -> io::Result<Option<String>> {
    unsafe {
        let set = SetupDiGetClassDevsW(
            &INTERFACE_GUID,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == 0 || set == -1 {
            return Err(last_error());
        }
        let result = find_in_set(set);
        SetupDiDestroyDeviceInfoList(set);
        result
    }
}

/// `cbSize` for `SP_DEVICE_INTERFACE_DETAIL_DATA_W` is 8 on x64/6 on x86;
/// `DevicePath` still starts at byte 4.
const DETAIL_CB_SIZE: usize = if std::mem::size_of::<usize>() == 8 {
    8
} else {
    6
};

fn detail_buffer(capacity: usize) -> Vec<u8> {
    let mut buffer = vec![0u8; capacity + DETAIL_CB_SIZE];
    buffer[..4].copy_from_slice(&(DETAIL_CB_SIZE as u32).to_le_bytes());
    buffer
}

/// Parses `DevicePath` out of a detail buffer. A buffer without a NUL-
/// terminated UTF-16 path is rejected instead of being read past its end.
fn detail_path(buffer: &[u8]) -> Option<String> {
    if buffer.len() < 4 + 2 {
        return None;
    }
    let path = &buffer[4..];
    let units: Vec<u16> = path
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .collect();
    let end = units.iter().position(|&unit| unit == 0)?;
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&units[..end]))
}

/// Reads one enumerated interface's detail. The first call probes the size;
/// the second must succeed or the failure is returned to the caller, so a
/// broken SetupAPI call can never be mistaken for "no device present".
unsafe fn read_interface_detail(
    set: HDEVINFO,
    interface_data: &SP_DEVICE_INTERFACE_DATA,
) -> io::Result<Option<String>> {
    let mut required = 0u32;
    let probed = SetupDiGetDeviceInterfaceDetailW(
        set,
        interface_data,
        ptr::null_mut(),
        0,
        &mut required,
        ptr::null_mut(),
    );
    if probed == 0 {
        let error = GetLastError();
        if error != ERROR_INSUFFICIENT_BUFFER && required == 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
    }
    if required == 0 || required == u32::MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SetupAPI returned an invalid device interface detail size",
        ));
    }

    let mut buffer = detail_buffer(required as usize);
    if SetupDiGetDeviceInterfaceDetailW(
        set,
        interface_data,
        buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W,
        buffer.len() as u32,
        ptr::null_mut(),
        ptr::null_mut(),
    ) == 0
    {
        let error = GetLastError();
        if error != ERROR_INSUFFICIENT_BUFFER {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        // The needed size grew between the probe and the read: retry once
        // with the newly reported size; a second failure is an error.
        let mut retry_required = 0u32;
        SetupDiGetDeviceInterfaceDetailW(
            set,
            interface_data,
            ptr::null_mut(),
            0,
            &mut retry_required,
            ptr::null_mut(),
        );
        let retry_size = if retry_required == 0 {
            required.saturating_mul(2)
        } else {
            retry_required
        };
        if retry_size == 0 || retry_size == u32::MAX {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        buffer = detail_buffer(retry_size as usize);
        if SetupDiGetDeviceInterfaceDetailW(
            set,
            interface_data,
            buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W,
            buffer.len() as u32,
            ptr::null_mut(),
            ptr::null_mut(),
        ) == 0
        {
            return Err(last_error());
        }
    }
    Ok(detail_path(&buffer))
}

unsafe fn find_in_set(set: HDEVINFO) -> io::Result<Option<String>> {
    let mut interface_data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
    interface_data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;

    let mut index = 0u32;
    loop {
        if SetupDiEnumDeviceInterfaces(
            set,
            ptr::null(),
            &INTERFACE_GUID,
            index,
            &mut interface_data,
        ) == 0
        {
            let error = GetLastError();
            if error == ERROR_NO_MORE_ITEMS {
                return Ok(None);
            }
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        index += 1;

        match read_interface_detail(set, &interface_data)? {
            Some(path) => return Ok(Some(path)),
            None => continue,
        }
    }
}

fn last_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_buffer_sets_cb_size_and_room_for_path() {
        let buffer = detail_buffer(64);
        assert_eq!(buffer.len(), 64 + DETAIL_CB_SIZE);
        let cb = u32::from_le_bytes(buffer[..4].try_into().unwrap());
        assert_eq!(cb as usize, DETAIL_CB_SIZE);
        if std::mem::size_of::<usize>() == 8 {
            assert_eq!(cb, 8);
        } else {
            assert_eq!(cb, 6);
        }
    }

    #[test]
    fn detail_path_reads_nul_terminated_utf16_path() {
        let mut buffer = detail_buffer(32);
        let text: Vec<u16> = "\\\\?\\usb#vid_0000".encode_utf16().collect();
        for (index, unit) in text.iter().enumerate() {
            let offset = 4 + index * 2;
            buffer[offset..offset + 2].copy_from_slice(&unit.to_ne_bytes());
        }
        assert_eq!(
            detail_path(&buffer).as_deref(),
            Some("\\\\?\\usb#vid_0000")
        );
    }

    #[test]
    fn detail_path_rejects_missing_terminator_and_empty_path() {
        // Entire buffer filled with non-NUL UTF-16 units (no terminator).
        let mut buffer = detail_buffer(8);
        for pair in buffer[4..].as_chunks_mut::<2>().0 {
            *pair = 0x0041u16.to_ne_bytes();
        }
        assert_eq!(detail_path(&buffer), None);

        // Immediately-terminated (empty) path.
        let buffer = detail_buffer(8);
        assert_eq!(detail_path(&buffer), None);

        // Odd trailing byte cannot form a terminator.
        let buffer = vec![8, 0, 0, 0, 0x41];
        assert_eq!(detail_path(&buffer), None);
    }
}
