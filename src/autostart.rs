//! Start-with-Windows helper using Task Scheduler.
//!
//! The release build runs elevated (the CPU driver needs it), so a Task
//! Scheduler entry with `ONLOGON` + `HIGHEST` starts silently at logon instead
//! of prompting through the HKCU Run key.
//!
//! The scheduled task is named `KELV`.

use crate::logging;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    GENERIC_READ, GENERIC_WRITE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, CREATE_ALWAYS, FILE_ATTRIBUTE_TEMPORARY, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
};

pub const TASK_NAME: &str = "KELV";
const TIMEOUT: Duration = Duration::from_secs(15);

struct RunResult {
    code: i32,
    output: String,
}

/// True when the scheduled task exists.
pub fn is_enabled() -> bool {
    run(&query_args()).is_ok_and(|result| result.code == 0)
}

/// Registers or removes the ONLOGON boot task. When `exe` is given the task
/// points at it explicitly (the installer passes the installed copy).
pub fn set(enable: bool, exe: Option<&Path>) -> Result<(), String> {
    if enable {
        let exe = match exe {
            Some(path) => path.to_path_buf(),
            None => std::env::current_exe()
                .map_err(|error| format!("cannot determine executable path: {error}"))?,
        };
        let result = run(&create_args(&exe))?;
        if result.code == 0 {
            Ok(())
        } else {
            Err(format!(
                "schtasks /Create exited with code {}{}",
                result.code,
                format_output(&result.output)
            ))
        }
    } else {
        if !is_enabled() {
            return Ok(());
        }
        let result = run(&delete_args())?;
        if result.code == 0 {
            Ok(())
        } else {
            Err(format!(
                "schtasks /Delete exited with code {}{}",
                result.code,
                format_output(&result.output)
            ))
        }
    }
}

fn format_output(output: &str) -> String {
    if output.is_empty() {
        String::new()
    } else {
        format!(": {output}")
    }
}

fn query_args() -> Vec<String> {
    vec![
        "/Query".to_owned(),
        "/TN".to_owned(),
        TASK_NAME.to_owned(),
    ]
}

fn delete_args() -> Vec<String> {
    vec![
        "/Delete".to_owned(),
        "/TN".to_owned(),
        TASK_NAME.to_owned(),
        "/F".to_owned(),
    ]
}

fn create_args(exe: &Path) -> Vec<String> {
    vec![
        "/Create".to_owned(),
        "/TN".to_owned(),
        TASK_NAME.to_owned(),
        "/TR".to_owned(),
        format!("\"{}\"", exe.display()),
        "/SC".to_owned(),
        "ONLOGON".to_owned(),
        "/RL".to_owned(),
        "HIGHEST".to_owned(),
        "/F".to_owned(),
    ]
}

/// Windows command-line quoting (same rules as the C runtime / Rust std).
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|ch| ch == ' ' || ch == '\t' || ch == '"') {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..=backslashes {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..backslashes {
        out.push('\\');
    }
    out.push('"');
    out
}

fn command_line(args: &[String]) -> Vec<u16> {
    let mut line = String::from("schtasks.exe");
    for arg in args {
        line.push(' ');
        line.push_str(&quote_arg(arg));
    }
    line.encode_utf16().chain(std::iter::once(0)).collect()
}

fn capture_path() -> PathBuf {
    logging::temp_directory().join(format!("schtasks-{}.out", std::process::id()))
}

/// Opens an inheritable temporary file that receives schtasks stdout/stderr so
/// failures (for example "Access is denied" or invalid arguments) can be
/// recorded in `install.log`.
fn open_capture(path: &Path) -> HANDLE {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let security = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };
    unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &security,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_TEMPORARY,
            ptr::null_mut(),
        )
    }
}

fn close_capture(handle: HANDLE, active: bool, path: &Path) -> String {
    if !active {
        return String::new();
    }
    unsafe {
        CloseHandle(handle);
    }
    let bytes = fs::read(path).unwrap_or_default();
    let _ = fs::remove_file(path);
    logging::cleanup_empty_temp_directory();
    decode_output(&bytes)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `schtasks.exe` writes Unicode (UTF-16LE, often with a BOM) when redirected;
/// some Windows builds emit the console code page instead. Decode both.
fn decode_output(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16le(rest);
    }
    if bytes.len() >= 2 && bytes.iter().skip(1).step_by(2).take(8).any(|&byte| byte == 0) {
        return decode_utf16le(bytes);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let (chunks, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = chunks
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

fn run(args: &[String]) -> Result<RunResult, String> {
    let mut line = command_line(args);
    let capture_path = capture_path();
    let capture = open_capture(&capture_path);
    let has_capture = !capture.is_null() && capture != INVALID_HANDLE_VALUE;

    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    if has_capture {
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdInput = capture;
        startup.hStdOutput = capture;
        startup.hStdError = capture;
    }
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let created = unsafe {
        CreateProcessW(
            ptr::null(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            i32::from(has_capture),
            CREATE_NO_WINDOW,
            ptr::null(),
            ptr::null(),
            &startup,
            &mut process,
        )
    };
    if created == 0 {
        let error = unsafe { GetLastError() };
        close_capture(capture, has_capture, &capture_path);
        return Err(format!("failed to start schtasks.exe (error {error})"));
    }
    unsafe {
        CloseHandle(process.hThread);
    }
    let started = Instant::now();
    loop {
        let wait = unsafe { WaitForSingleObject(process.hProcess, 50) };
        if wait == WAIT_OBJECT_0 {
            let mut code = 0u32;
            unsafe {
                GetExitCodeProcess(process.hProcess, &mut code);
                CloseHandle(process.hProcess);
            }
            let output = close_capture(capture, has_capture, &capture_path);
            return Ok(RunResult {
                code: code as i32,
                output,
            });
        }
        if wait != WAIT_TIMEOUT || started.elapsed() >= TIMEOUT {
            unsafe {
                TerminateProcess(process.hProcess, 1);
                WaitForSingleObject(process.hProcess, 1000);
                CloseHandle(process.hProcess);
            }
            close_capture(capture, has_capture, &capture_path);
            return Err("schtasks.exe timed out after 15 s".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_args_match_schtasks_shape() {
        let exe = PathBuf::from(r"C:\Program Files\KELV\kelv.exe");
        let args = create_args(&exe);
        assert_eq!(
            args,
            vec![
                "/Create",
                "/TN",
                "KELV",
                "/TR",
                "\"C:\\Program Files\\KELV\\kelv.exe\"",
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/F",
            ]
        );
        let line = String::from_utf16_lossy(&command_line(&args)[..command_line(&args).len() - 1]);
        assert!(line.starts_with("schtasks.exe /Create /TN KELV /TR "));
        assert!(line.contains(r#"\"C:\Program Files\KELV\kelv.exe\""#));
    }

    #[test]
    fn query_and_delete_args_are_scoped_to_the_kelv_task() {
        assert_eq!(query_args(), vec!["/Query", "/TN", "KELV"]);
        assert_eq!(delete_args(), vec!["/Delete", "/TN", "KELV", "/F"]);
    }

    #[test]
    fn schtasks_output_decoding_handles_unicode_and_ansi() {
        let mut unicode = vec![0xFF, 0xFE];
        for unit in "ERROR: Access is denied.\r\n".encode_utf16() {
            unicode.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_output(&unicode), "ERROR: Access is denied.\r\n");

        let no_bom: Vec<u8> = "ERROR: denied"
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        assert_eq!(decode_output(&no_bom), "ERROR: denied");
        assert_eq!(decode_output(b"ERROR: plain"), "ERROR: plain");
    }
}
