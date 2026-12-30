//! Tray settings persistence in `HKCU\Software\KELV`.
//!
//! Zen, Graph, and Pause survive a reboot; Brightness is a one-shot
//! panel command (consumed once by the stream loop), not a setting, so it
//! is not stored. Missing values fall back to the defaults.

use std::ptr;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, RRF_RT_REG_DWORD,
};

pub const SETTINGS_KEY: &str = r"Software\KELV";
const VALUE_ZEN: &str = "Zen";
const VALUE_GRAPH: &str = "Graph";
const VALUE_PAUSED: &str = "Paused";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub zen: bool,
    pub graph: bool,
    pub paused: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_bool(key: HKEY, name: &str) -> bool {
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            key,
            ptr::null(),
            wide(name).as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    status == 0 && value != 0
}

fn load_from(subkey: &str) -> Settings {
    let mut settings = Settings::default();
    let mut key: HKEY = ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(subkey).as_ptr(), 0, KEY_READ, &mut key) }
        != 0
    {
        return settings;
    }
    settings.zen = read_bool(key, VALUE_ZEN);
    settings.graph = read_bool(key, VALUE_GRAPH);
    settings.paused = read_bool(key, VALUE_PAUSED);
    unsafe { RegCloseKey(key) };
    settings
}

fn save_to(subkey: &str, settings: &Settings) -> bool {
    let mut key: HKEY = ptr::null_mut();
    if unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(subkey).as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_WRITE,
            ptr::null_mut(),
            &mut key,
            ptr::null_mut(),
        )
    } != 0
    {
        return false;
    }
    let mut ok = true;
    for (name, value) in [
        (VALUE_ZEN, settings.zen),
        (VALUE_GRAPH, settings.graph),
        (VALUE_PAUSED, settings.paused),
    ] {
        let data = u32::from(value);
        if unsafe {
            RegSetValueExW(
                key,
                wide(name).as_ptr(),
                0,
                REG_DWORD,
                (&data as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        } != 0
        {
            ok = false;
        }
    }
    unsafe { RegCloseKey(key) };
    ok
}

fn remove_from(subkey: &str) {
    unsafe {
        if RegDeleteKeyW(HKEY_CURRENT_USER, wide(subkey).as_ptr()) != 0 && GetLastError() != 2 {
            // Best effort: a missing key is already the desired state.
        }
    }
}

/// Loads the persisted tray settings; defaults when nothing was saved.
pub fn load() -> Settings {
    load_from(SETTINGS_KEY)
}

/// Persists the tray settings. Failures are ignored: settings are a
/// convenience, not a hard requirement.
pub fn save(settings: &Settings) {
    let _ = save_to(SETTINGS_KEY, settings);
}

/// Deletes the persisted settings (called on uninstall).
pub fn remove() {
    remove_from(SETTINGS_KEY);
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = r"Software\KELV\test-settings";

    #[test]
    fn load_defaults_when_key_missing() {
        remove_from(TEST_KEY);
        assert_eq!(load_from(TEST_KEY), Settings::default());
    }

    #[test]
    fn save_and_load_round_trip() {
        let wanted = Settings {
            zen: true,
            graph: true,
            paused: true,
        };
        assert!(save_to(TEST_KEY, &wanted));
        assert_eq!(load_from(TEST_KEY), wanted);
        let other = Settings {
            zen: false,
            graph: true,
            paused: false,
        };
        assert!(save_to(TEST_KEY, &other));
        assert_eq!(load_from(TEST_KEY), other);
        remove_from(TEST_KEY);
        assert_eq!(load_from(TEST_KEY), Settings::default());
    }
}
