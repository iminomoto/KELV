//! Console lifecycle bridge: turn console close/Ctrl+C/logoff/shutdown into the
//! same graceful tray shutdown used by the Exit menu. No polling or worker thread
//! is created by the application; Windows invokes the callback only on an event.

use std::ptr;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, SetConsoleCtrlHandler, SetStdHandle, ATTACH_PARENT_PROCESS,
    CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

/// Windows gives close/logoff/shutdown handlers about five seconds.
const HANDLER_GRACE_MS: u32 = 4_500;

static SHUTDOWN_DONE: AtomicIsize = AtomicIsize::new(0);

/// Release builds are GUI-subsystem, so no console window is created when the
/// exe is launched from Explorer or a shortcut. Attach stdout/stderr to an
/// existing parent console when one is present (CLI flags keep printing), and
/// otherwise point missing handles at NUL so `println!`/`eprintln!` are safe
/// no-ops. Inherited/redirected handles are left untouched.
pub fn attach_output() {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let err = GetStdHandle(STD_ERROR_HANDLE);
        let missing = |handle: HANDLE| handle.is_null() || handle == INVALID_HANDLE_VALUE;
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            // AttachConsole may install the console's handles; restore any
            // inherited/redirected handles so pipes and files keep working.
            if !missing(out) {
                SetStdHandle(STD_OUTPUT_HANDLE, out);
            }
            if !missing(err) {
                SetStdHandle(STD_ERROR_HANDLE, err);
            }
            return;
        }
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let err = GetStdHandle(STD_ERROR_HANDLE);
        if !missing(out) && !missing(err) {
            return;
        }
        let nul = [b'N' as u16, b'U' as u16, b'L' as u16, 0];
        let handle = CreateFileW(
            nul.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return;
        }
        if missing(out) {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
        }
        if missing(err) {
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

pub fn install() {
    unsafe {
        let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
        if !event.is_null() {
            SHUTDOWN_DONE.store(event as isize, Ordering::Release);
        }
        SetConsoleCtrlHandler(Some(handler), 1);
    }
}

/// Called on the main thread once tray and worker cleanup has finished.
/// The console handler stays alive until then, because Windows terminates the
/// process as soon as the last console handler returns.
pub fn shutdown_complete() {
    let event = SHUTDOWN_DONE.load(Ordering::Acquire);
    if event != 0 {
        unsafe {
            SetEvent(event as HANDLE);
        }
    }
}

unsafe extern "system" fn handler(event: u32) -> i32 {
    match event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT
        | CTRL_SHUTDOWN_EVENT => {
            crate::tray::request_shutdown();
            let done = SHUTDOWN_DONE.load(Ordering::Acquire) as HANDLE;
            if !done.is_null() && WaitForSingleObject(done, HANDLER_GRACE_MS) == WAIT_OBJECT_0 {
                // The main thread is exiting with the real status code. Give it
                // time to finish before this handler returns control to the
                // console host, which would otherwise terminate the process.
                std::thread::sleep(Duration::from_secs(1));
            }
            1
        }
        _ => 0,
    }
}
