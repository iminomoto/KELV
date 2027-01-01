//! Tray settings persistence in `HKCU\Software\KELV`.
//!
//! Only the Zen and Graph views survive a reboot. Pause is transient —
//! the app always starts resumed, so a forgotten pause can't strand the
//! panel — and Brightness is a one-shot panel command (consumed once by
//! the stream loop), not a setting. Missing values fall back to defaults.

use std::ptr;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, RRF_RT_REG_DWORD,
};

pub const SETTINGS_KEY: &str = r"Software\KELV";
const VALUE_ZEN: &str = "Zen";
const VALUE_GRAPH: &str = "Graph";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub zen: bool,
    pub graph: bool,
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

pub(crate) fn load_from(subkey: &str) -> Settings {
    let mut settings = Settings::default();
    let mut key: HKEY = ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(subkey).as_ptr(), 0, KEY_READ, &mut key) }
        != 0
    {
        return settings;
    }
    settings.zen = read_bool(key, VALUE_ZEN);
    settings.graph = read_bool(key, VALUE_GRAPH);
    unsafe { RegCloseKey(key) };
    settings
}

pub(crate) fn save_to(subkey: &str, settings: &Settings) -> bool {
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
    for (name, value) in [(VALUE_ZEN, settings.zen), (VALUE_GRAPH, settings.graph)] {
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

pub(crate) fn remove_from(subkey: &str) {
    // RegDeleteTreeW removes all values and descendant keys; RegDeleteKeyW
    // then removes the now-empty key itself. RegDeleteKeyW alone fails with
    // ERROR_ACCESS_DENIED when the key still has subkeys. Best effort: a
    // missing key is already the desired state.
    unsafe {
        let path = wide(subkey);
        RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr());
        RegDeleteKeyW(HKEY_CURRENT_USER, path.as_ptr());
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

/// RAII guard for a unique, test-only registry key. Kept outside
/// `Software\KELV` so tests never create, modify, or delete anything in the
/// production settings key. The subkey is removed on drop, including unwind.
#[cfg(test)]
pub(crate) struct TestKey {
    subkey: String,
}

#[cfg(test)]
impl TestKey {
    pub(crate) fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let subkey = format!(
            r"Software\KELV-test-{}-{}-{}",
            std::process::id(),
            label,
            id
        );
        // Remove any stale leftover before the test starts using this key.
        remove_from(&subkey);
        Self { subkey }
    }

    pub(crate) fn path(&self) -> &str {
        &self.subkey
    }
}

#[cfg(test)]
impl Drop for TestKey {
    fn drop(&mut self) {
        remove_from(&self.subkey);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_defaults_when_key_missing() {
        let key = TestKey::new("load-defaults");
        remove_from(key.path());
        assert_eq!(load_from(key.path()), Settings::default());
    }

    #[test]
    fn save_and_load_round_trip() {
        let key = TestKey::new("save-load-round-trip");
        let wanted = Settings {
            zen: true,
            graph: true,
        };
        assert!(save_to(key.path(), &wanted));
        assert_eq!(load_from(key.path()), wanted);
        let other = Settings {
            zen: false,
            graph: true,
        };
        assert!(save_to(key.path(), &other));
        assert_eq!(load_from(key.path()), other);
        remove_from(key.path());
        assert_eq!(load_from(key.path()), Settings::default());
    }

    #[test]
    fn remove_from_deletes_key_with_child_subkeys() {
        let key = TestKey::new("remove-tree");
        let child = format!(r"{}\Child", key.path());
        let grandchild = format!(r"{}\Child\Grandchild", key.path());
        assert!(save_to(key.path(), &Settings { zen: true, graph: false }));
        assert!(save_to(&child, &Settings { zen: false, graph: true }));
        assert!(save_to(&grandchild, &Settings { zen: true, graph: true }));
        assert!(load_from(&grandchild).graph);

        // RegDeleteKeyW alone fails with ERROR_ACCESS_DENIED while subkeys
        // exist; remove_from must delete the whole tree.
        remove_from(key.path());
        assert_eq!(load_from(key.path()), Settings::default());
        assert_eq!(load_from(&child), Settings::default());
        assert_eq!(load_from(&grandchild), Settings::default());
        assert!(!key_exists(key.path()), "parent key still exists");
        assert!(!key_exists(&child), "child key still exists");
    }

    fn key_exists(subkey: &str) -> bool {
        let mut key: HKEY = ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, wide(subkey).as_ptr(), 0, KEY_READ, &mut key)
        };
        if status == 0 {
            unsafe { RegCloseKey(key) };
            true
        } else {
            false
        }
    }

    #[test]
    fn test_key_guard_removes_subkey_on_drop() {
        let path = {
            let key = TestKey::new("guard-drop");
            assert!(save_to(
                key.path(),
                &Settings {
                    zen: true,
                    graph: true,
                }
            ));
            key.path().to_owned()
        };
        assert_eq!(load_from(&path), Settings::default());
    }
}
