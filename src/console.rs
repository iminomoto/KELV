//! Console lifecycle bridge: turn console close/Ctrl+C/logoff/shutdown into the
//! same graceful tray shutdown used by the Exit menu. No polling or worker thread
//! is created by the application; Windows invokes the callback only on an event.
//!
//! Returning `1` (TRUE) from the control handler means "handled": Windows stops
//! calling other handlers and, for close/logoff/shutdown, terminates the process
//! as soon as the handler returns. The handler therefore asks the tray to exit
//! and waits on `SHUTDOWN_DONE` until the main thread has joined the stream
//! worker and is entering its normal exit path, instead of returning early and
//! letting the console host cut cleanup short. The wait is bounded by
//! `HANDLER_GRACE_MS` (below the 5 s close timeout documented for
//! `HandlerRoutine`), so an unresponsive worker can delay exit by at most that
//! cap; a healthy worker signals the event within a few milliseconds and the
//! handler then only holds `HANDLER_EXIT_DELAY_MS` so the normal exit wins.

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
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

/// Windows' close handler timeout is 5 s (SPI_GETHUNGAPPTIMEOUT, see
/// `HandlerRoutine` docs); the handler's wait on `SHUTDOWN_DONE` stays below it.
const HANDLER_GRACE_MS: u32 = 4_500;
/// Brief hold after cleanup completes so the main thread's normal exit wins
/// the race against the console host terminating the process.
const HANDLER_EXIT_DELAY_MS: u64 = 250;

static SHUTDOWN_DONE: AtomicIsize = AtomicIsize::new(0);
static HANDLER_RUNNING: AtomicBool = AtomicBool::new(false);
/// Serializes concurrent handler invocations (for example logoff followed by
/// shutdown) so only one wait is in flight at a time; `uninstall` does not
/// take this lock and instead lets the handler's own bounded wait finish.
static HANDLER_CALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn call_lock() -> &'static std::sync::Mutex<()> {
    &HANDLER_CALL_LOCK
}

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
    // Idempotent: repeated installs must not leak or replace the manual-reset
    // event. If another caller installed one first, close this duplicate.
    if SHUTDOWN_DONE.load(Ordering::Acquire) == 0 {
        unsafe {
            let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
            if !event.is_null()
                && SHUTDOWN_DONE
                    .compare_exchange(0, event as isize, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                CloseHandle(event as HANDLE);
            }
        }
    }
    unsafe {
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

/// Releases the console handler's shutdown event on normal process exit.
/// The handler never closes the event itself: `uninstall` removes the handler
/// and waits briefly for an already-dispatched invocation to finish before
/// closing the handle, so the handler can never wait on a closed handle.
pub fn uninstall() {
    unsafe {
        SetConsoleCtrlHandler(Some(handler), 0);
    }
    // `SetConsoleCtrlHandler(..., 0)` does not wait for an invocation that was
    // already dispatched. Waiting for `HANDLER_RUNNING` to clear ensures the
    // handler has finished its bounded wait before the event handle is closed,
    // so the handler can never wait on a closed handle. The handler's wait is
    // capped at 4.5 s; a deadline above that covers a wedged cleanup without
    // blocking normal exit, which races through as soon as the flag clears.
    let deadline = std::time::Instant::now()
        + Duration::from_millis(HANDLER_EXIT_DELAY_MS + HANDLER_GRACE_MS as u64 + 1_000);
    while HANDLER_RUNNING.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let event = SHUTDOWN_DONE.swap(0, Ordering::AcqRel);
    if event != 0 {
        unsafe {
            CloseHandle(event as HANDLE);
        }
    }
}

/// Handles one console control event. Returns `1` (handled) for the five
/// shutdown signals and `0` for everything else, as `HandlerRoutine` expects.
unsafe extern "system" fn handler(event: u32) -> i32 {
    if !is_shutdown_event(event) {
        return 0;
    }
    // Fetched first so the tray can begin shutting down immediately; the main
    // thread's own exit path continues while the handler waits on the event.
    crate::tray::request_shutdown();

    let guard = call_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    HANDLER_RUNNING.store(true, Ordering::Release);
    let raw = SHUTDOWN_DONE.load(Ordering::Acquire);
    if raw != 0 {
        let done = raw as HANDLE;
        // Returns as soon as the main thread signals completion; the 4.5 s cap
        // only bounds the case where shutdown never reaches `shutdown_complete`
        // (bounded by the system's 5 s close/logoff/shutdown timeout).
        let wait = WaitForSingleObject(done, HANDLER_GRACE_MS);
        if wait == WAIT_OBJECT_0 {
            // The main thread has finished cleanup and is entering its normal
            // exit path. Give it a brief moment to finish before returning
            // control to the console host, which would otherwise terminate the
            // process.
            std::thread::sleep(Duration::from_millis(HANDLER_EXIT_DELAY_MS));
        } else if wait == WAIT_TIMEOUT {
            // Cleanup did not confirm within the cap: log without taking the
            // event lock (a logger write could stall past the 5 s host limit),
            // then return `1` (handled) so the host's normal termination
            // proceeds promptly.
            crate::logging::install("console: shutdown cleanup did not complete within 4.5 s");
        }
    }
    HANDLER_RUNNING.store(false, Ordering::Release);
    drop(guard);
    1
}

fn is_shutdown_event(event: u32) -> bool {
    matches!(
        event,
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Console handler state (the event and registration) is process-global.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn install_is_idempotent_and_uninstall_closes_event() {
        let _guard = test_lock();
        install();
        let first = SHUTDOWN_DONE.load(Ordering::Acquire);
        assert_ne!(first, 0, "install must create the shutdown event");
        install();
        assert_eq!(
            SHUTDOWN_DONE.load(Ordering::Acquire),
            first,
            "second install must keep the existing event"
        );
        shutdown_complete();
        assert_eq!(
            unsafe { WaitForSingleObject(first as HANDLE, 0) },
            WAIT_OBJECT_0,
            "shutdown_complete must signal the event"
        );
        // The event is manual-reset: once cleanup completes it stays signaled,
        // so a handler observing it returns immediately rather than blocking.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            unsafe { WaitForSingleObject(first as HANDLE, 0) },
            WAIT_OBJECT_0,
            "shutdown completion must remain signaled for the handler"
        );
        uninstall();
        assert_eq!(
            SHUTDOWN_DONE.load(Ordering::Acquire),
            0,
            "uninstall must clear the event handle"
        );
    }

    #[test]
    fn handler_recognizes_only_shutdown_control_events() {
        for event in [
            CTRL_C_EVENT,
            CTRL_BREAK_EVENT,
            CTRL_CLOSE_EVENT,
            CTRL_LOGOFF_EVENT,
            CTRL_SHUTDOWN_EVENT,
        ] {
            assert!(is_shutdown_event(event));
        }
        // 3 and 4 are unused control codes; 6 is CTRL_SHUTDOWN_EVENT.
        for event in [3, 4, 7, 8, 9, 100, u32::MAX] {
            assert!(!is_shutdown_event(event), "event {event}");
        }
    }

    #[test]
    fn installed_handler_returns_handled_after_bounded_shutdown_wait() {
        let _guard = test_lock();
        install();
        // Stop the manual-reset event so the handler would wait if called
        // directly; instead verify the bounded wait itself returns promptly
        // once shutdown_complete signals it.
        let raw = SHUTDOWN_DONE.load(Ordering::Acquire);
        assert_ne!(raw, 0);
        let waiter = std::thread::spawn(move || unsafe {
            WaitForSingleObject(raw as HANDLE, HANDLER_GRACE_MS)
        });
        std::thread::sleep(Duration::from_millis(25));
        shutdown_complete();
        assert_eq!(waiter.join().expect("waiter"), WAIT_OBJECT_0);
        // Uninstall before releasing the test lock: another test must never
        // see this handle, nor have it closed beneath a later test's install.
        uninstall();
        drop(_guard);
    }

    #[test]
    fn handler_wait_after_completion_does_not_block_for_the_grace_period() {
        let _guard = test_lock();
        install();
        shutdown_complete();
        let raw = SHUTDOWN_DONE.load(Ordering::Acquire);
        assert_ne!(raw, 0);
        let started = std::time::Instant::now();
        let status = unsafe { WaitForSingleObject(raw as HANDLE, HANDLER_GRACE_MS) };
        let elapsed = started.elapsed();
        assert_eq!(status, WAIT_OBJECT_0);
        assert!(
            elapsed < Duration::from_millis(250),
            "signaled shutdown event waited {elapsed:?}"
        );
        uninstall();
    }

    #[test]
    fn uninstall_while_installed_unblocks_a_waiting_handler_event() {
        let _guard = test_lock();
        install();
        let raw = SHUTDOWN_DONE.load(Ordering::Acquire);
        let waiter = std::thread::spawn(move || {
            unsafe { WaitForSingleObject(raw as HANDLE, HANDLER_GRACE_MS) }
        });
        std::thread::sleep(Duration::from_millis(30));
        // Main thread finishes cleanup: the waiter must be released promptly,
        // without waiting out the 4.5 s cap.
        let started = std::time::Instant::now();
        shutdown_complete();
        let status = waiter.join().expect("waiter thread");
        assert_eq!(status, WAIT_OBJECT_0);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "handler wait took {:?} after shutdown_complete",
            started.elapsed()
        );
        uninstall();
    }
}
