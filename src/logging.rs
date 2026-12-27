//! Append-only diagnostics in `%LOCALAPPDATA%\KELV\logs\`:
//! - `install.log` for deploy/update/autostart events (the installer has no UI)
//! - `crash.log` for panics and fatal startup failures
//!
//! `%TEMP%\KELV\` holds only transient artifacts (the verified PawnIO
//! setup download and `schtasks.exe` output captures). Each is removed after
//! use, stale leftovers from aborted runs are swept on startup, and the empty
//! temp directory is removed when the process exits.
//!
//! Logging never allocates fallible resources on the failure path in a way that
//! can abort; every function is best-effort and silent on I/O errors.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

const LEGACY_TEMP_LOG_NAMES: [&str; 2] = ["install.log", "crash.log"];
const STALE_ARTIFACT_AGE: Duration = Duration::from_secs(10 * 60);

fn local_app_data() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("LOCALAPPDATA") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    std::env::var_os("USERPROFILE")
        .filter(|value| !value.is_empty())
        .map(|value| PathBuf::from(value).join("AppData").join("Local"))
}

/// Persistent log directory under LocalAppData.
pub fn directory() -> PathBuf {
    local_app_data()
        .map(|base| base.join("KELV").join("logs"))
        .unwrap_or_else(|| temp_directory().join("logs"))
}

/// Transient working directory under `%TEMP%`.
pub fn temp_directory() -> PathBuf {
    std::env::temp_dir().join("KELV")
}

pub fn install_log_path() -> PathBuf {
    directory().join("install.log")
}

pub fn crash_log_path() -> PathBuf {
    directory().join("crash.log")
}

/// Migrates pre-0.4.0 temp logs into LocalAppData, sweeps stale transient
/// artifacts left by aborted runs, and leaves the temp directory clean.
pub fn prepare() {
    let temp = temp_directory();
    let logs = directory();
    for name in LEGACY_TEMP_LOG_NAMES {
        migrate_log_file(&temp.join(name), &logs.join(name));
    }
    cleanup_stale_temp_artifacts();
}

/// Best-effort final sweep when the process exits normally.
pub fn finish_cleanup() {
    cleanup_stale_temp_artifacts();
    cleanup_empty_temp_directory();
}

pub fn cleanup_empty_temp_directory() {
    let _ = fs::remove_dir(temp_directory());
}

/// Removes the persistent log directory after a successful uninstall.
pub fn remove_log_directory() {
    let _ = fs::remove_dir_all(directory());
}

pub fn install(message: &str) {
    append(&install_log_path(), message);
}

pub fn crash(kind: &str, detail: &str) {
    append(&crash_log_path(), &format!("{kind}: {detail}"));
}

/// Installs a panic hook that records panics before the release profile's
/// `panic = "abort"` terminates the process.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        let location = info
            .location()
            .map(|location| {
                format!(
                    "{}:{}:{}",
                    location.file(),
                    location.line(),
                    location.column()
                )
            })
            .unwrap_or_else(|| "<unknown>".to_owned());
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "non-string panic payload".to_owned()
        };
        crash(
            "panic",
            &format!("thread '{name}' at {location}: {payload}"),
        );
        // The default hook is replaced, so mirror its message to stderr when a
        // terminal is attached.
        eprintln!("kelv panicked: {payload} ({location})");
    }));
}

fn migrate_log_file(legacy: &Path, dest: &Path) -> bool {
    let Ok(bytes) = fs::read(legacy) else {
        return false;
    };
    let Some(parent) = dest.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let separator: &[u8] = match fs::read(dest) {
        Ok(existing) if existing.is_empty() || existing.ends_with(b"\n") => b"",
        Ok(_) => b"\n",
        Err(_) => b"",
    };
    let result = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dest)
        .and_then(|mut file| {
            file.write_all(separator)?;
            file.write_all(&bytes)
        });
    if result.is_ok() {
        let _ = fs::remove_file(legacy);
        true
    } else {
        false
    }
}

fn is_temp_artifact(name: &str) -> bool {
    (name.starts_with("PawnIO_setup-") && name.ends_with(".exe"))
        || (name.starts_with("schtasks-") && name.ends_with(".out"))
}

fn cleanup_stale_temp_artifacts() {
    let Ok(entries) = fs::read_dir(temp_directory()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_temp_artifact(name) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let stale = metadata
            .modified()
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= STALE_ARTIFACT_AGE);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn append(path: &Path, line: &str) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(file, "[{}] {line}", timestamp());
}

fn timestamp() -> String {
    let mut time: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_writes_timestamped_lines() {
        let dir = std::env::temp_dir().join(format!("KELV-logtest-{}", std::process::id()));
        let path = dir.join("test.log");
        let _ = fs::remove_dir_all(&dir);
        append(&path, "first line");
        append(&path, "second line");
        let text = fs::read_to_string(&path).expect("log written");
        let _ = fs::remove_dir_all(&dir);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with('[') && lines[0].ends_with("] first line"));
        assert!(lines[1].starts_with('[') && lines[1].ends_with("] second line"));
    }

    #[test]
    fn temp_artifact_names_are_scoped() {
        assert!(is_temp_artifact("PawnIO_setup-1234.exe"));
        assert!(is_temp_artifact("schtasks-1234.out"));
        assert!(!is_temp_artifact("install.log"));
        assert!(!is_temp_artifact("PawnIO_setup-1234.tmp"));
        assert!(!is_temp_artifact("soak-launch-1.out"));
    }

    #[test]
    fn legacy_temp_log_migrates_and_is_removed() {
        let root = std::env::temp_dir().join(format!("KELV-migtest-{}", std::process::id()));
        let legacy = root.join("temp").join("install.log");
        let dest = root.join("logs").join("install.log");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(legacy.parent().expect("legacy parent")).expect("create temp dir");
        fs::create_dir_all(dest.parent().expect("dest parent")).expect("create log dir");
        fs::write(&legacy, "legacy line\n").expect("write legacy log");
        fs::write(&dest, "existing line").expect("write current log");

        assert!(migrate_log_file(&legacy, &dest));
        assert!(!legacy.exists());
        assert_eq!(
            fs::read_to_string(&dest).expect("migrated log"),
            "existing line\nlegacy line\n"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
