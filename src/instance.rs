//! Named-mutex single-instance guard.
//!
//! Uses `KELV-LM360`, distinct from the C# app's `KELV-LM360`, so the
//! Rust port never prevents the installed C# KELV from starting.

use std::ptr;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HANDLE,
};
use windows_sys::Win32::System::Threading::CreateMutexW;

pub const MUTEX_NAME: &str = "KELV-LM360";

pub struct SingleInstance {
    handle: HANDLE,
}

impl SingleInstance {
    /// Returns `Ok(None)` when another instance already owns the mutex.
    pub fn acquire(name: &str) -> Result<Option<Self>, String> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            SetLastError(0);
            let handle = CreateMutexW(ptr::null(), 0, wide.as_ptr());
            if handle.is_null() {
                return Err(format!("CreateMutexW failed (error {})", GetLastError()));
            }
            let error = GetLastError();
            if error == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                Ok(None)
            } else {
                Ok(Some(Self { handle }))
            }
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_MUTEX_ID: AtomicU64 = AtomicU64::new(0);

    fn test_mutex_name() -> String {
        format!(
            "KELV-test-{}-{}",
            std::process::id(),
            NEXT_MUTEX_ID.fetch_add(1, Ordering::Relaxed)
        )
    }

    #[test]
    fn second_acquisition_is_rejected_until_first_is_dropped() {
        let name = test_mutex_name();
        // Each handle is owned by a `SingleInstance`, whose Drop closes it.
        // Locals keep the guards (and their mutex handles) alive until the
        // explicit drops below; unwinding also closes them via Drop.
        let first = SingleInstance::acquire(&name)
            .expect("mutex creation")
            .expect("first instance");
        let second = SingleInstance::acquire(&name).expect("second mutex creation");
        assert!(second.is_none());
        drop(first);
        let third = SingleInstance::acquire(&name).expect("third mutex creation");
        assert!(third.is_some());
        drop(third);
    }
}
