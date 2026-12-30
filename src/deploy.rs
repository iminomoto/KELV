//! Self-install / update / uninstall flow for the single-file exe.
//!
//! The exe copies itself to
//! `%LOCALAPPDATA%\KELV\app\kelv.exe`, registers the ONLOGON
//! `KELV` scheduled task pointing at the installed copy, and starts that
//! copy. The installed copy is the one that keeps running, so the app survives
//! removal of the download/target folder.
//!
//! Deliberate deviation from C#: the folder, exe, task and mutex names are
//! Rust-specific so an installed KELV is never overwritten or stopped.
//! When a different-version exe is deployed while the installed copy is
//! running, the installed copy is asked to close gracefully (WM_CLOSE to its
//! tray window) before the file is replaced, so worker join and clean shutdown
//! complete.

use crate::{autostart, logging};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, SYNCHRONIZE, MOVEFILE_DELAY_UNTIL_REBOOT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, PostMessageW, SW_SHOWNORMAL, WM_CLOSE,
};

const EXE_NAME: &str = "kelv.exe";
const TRAY_CLASS: &str = "KELVTray";
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\KELV";

pub struct DeployReport {
    pub messages: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn current_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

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

pub fn app_root_dir() -> Option<PathBuf> {
    local_app_data().map(|base| base.join("KELV"))
}

pub fn install_dir() -> Option<PathBuf> {
    app_root_dir().map(|base| base.join("app"))
}

pub fn installed_exe() -> Option<PathBuf> {
    install_dir().map(|dir| dir.join(EXE_NAME))
}

pub fn is_installed_location() -> bool {
    installed_exe().is_some_and(|installed| same_path(&current_exe(), &installed))
}

/// No-argument launches from outside the install folder act as install/update,
/// unless `KELV_NODEPLOY=1` requests a development run.
pub fn should_auto_deploy() -> bool {
    std::env::var("KELV_NODEPLOY").ok().as_deref() != Some("1") && !is_installed_location()
}

fn normalize(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.trim_end_matches('\\').to_lowercase()
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    !a.as_os_str().is_empty() && normalize(a) == normalize(b)
}

struct ProcessEntry {
    pid: u32,
    path: Option<PathBuf>,
}

fn kelv_processes() -> Vec<ProcessEntry> {
    let mut entries = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return entries;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if name.eq_ignore_ascii_case(EXE_NAME) {
                    let pid = entry.th32ProcessID;
                    entries.push(ProcessEntry {
                        pid,
                        path: process_path(pid),
                    });
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    entries
}

fn process_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 32_768];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(
            &buffer[..size as usize],
        )))
    }
}

fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return true;
        }
        let result = WaitForSingleObject(handle, timeout.as_millis() as u32) == WAIT_OBJECT_0;
        CloseHandle(handle);
        result
    }
}

fn terminate(pid: u32) -> bool {
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut ok = TerminateProcess(handle, 1) != 0;
        if ok {
            ok = WaitForSingleObject(handle, 2000) == WAIT_OBJECT_0;
        }
        CloseHandle(handle);
        ok
    }
}

/// Asks the installed tray copy to close through its normal WM_CLOSE shutdown
/// path (so worker join and clean shutdown run), falling back to termination
/// only if it does not exit in time.
fn stop_installed_copy(installed: &Path) -> Result<bool, String> {
    let targets: Vec<u32> = kelv_processes()
        .into_iter()
        .filter(|process| {
            process.pid != std::process::id()
                && process
                    .path
                    .as_deref()
                    .is_some_and(|path| same_path(path, installed))
        })
        .map(|process| process.pid)
        .collect();
    if targets.is_empty() {
        return Ok(false);
    }

    unsafe {
        let class = wide(TRAY_CLASS);
        let window = FindWindowW(class.as_ptr(), ptr::null());
        if !window.is_null() {
            PostMessageW(window, WM_CLOSE, 0, 0);
        }
    }

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut remaining: Vec<u32> = targets;
    while !remaining.is_empty() && Instant::now() < deadline {
        remaining.retain(|&pid| !wait_for_exit(pid, Duration::from_millis(100)));
    }
    if remaining.is_empty() {
        logging::install("deploy: stopped running installed copy gracefully");
        return Ok(true);
    }
    for pid in remaining {
        terminate(pid);
    }
    logging::install("deploy: running installed copy did not close in time; terminated");
    Ok(true)
}

/// Sets one REG_SZ value under an open key. The wide string includes the
/// terminating NUL, which Windows expects for REG_SZ data.
fn set_sz(key: HKEY, name: &str, value: &str) -> bool {
    let name_wide = wide(name);
    let value_wide = wide(value);
    unsafe {
        RegSetValueExW(
            key,
            name_wide.as_ptr(),
            0,
            REG_SZ,
            value_wide.as_ptr() as *const u8,
            (value_wide.len() * 2) as u32,
        ) == 0
    }
}

/// Registers kelv in Add/Remove Programs (HKCU, so no elevation is needed).
/// The uninstall command is the installed exe itself with `--uninstall`, so
/// there is no separate uninstaller binary to maintain.
fn register_uninstall_entry(installed: &Path) -> Result<(), String> {
    let mut key: HKEY = ptr::null_mut();
    unsafe {
        let subkey = wide(UNINSTALL_KEY);
        let mut disposition: u32 = 0;
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            ptr::null_mut(),
            &mut key,
            &mut disposition,
        ) != 0 {
            return Err(format!(
                "create uninstall key failed (error {})",
                GetLastError()
            ));
        }
    }
    let uninstall_command = format!("\"{}\" --uninstall", installed.display());
    let install_location = installed
        .parent()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    let entries: &[(&str, String)] = &[
        ("DisplayName", "kelv".to_owned()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").to_owned()),
        ("Publisher", "kelv".to_owned()),
        ("UninstallString", uninstall_command.clone()),
        ("QuietUninstallString", uninstall_command.clone()),
        ("DisplayIcon", installed.display().to_string()),
        ("InstallLocation", install_location),
        ("NoModify", "1".to_owned()),
        ("NoRepair", "1".to_owned()),
        ("RemoveOnReboot", "1".to_owned()),
    ];
    let mut failed: Vec<String> = Vec::new();
    for (name, value) in entries {
        if !set_sz(key, name, value) {
            failed.push(name.to_string());
        }
    }
    unsafe { RegCloseKey(key) };
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("failed to write uninstall values: {}", failed.join(", ")))
    }
}

/// Removes the Add/Remove Programs entry. A missing key is not an error.
fn remove_uninstall_entry() -> Result<(), String> {
    let subkey = wide(UNINSTALL_KEY);
    unsafe {
        if RegDeleteKeyW(HKEY_CURRENT_USER, subkey.as_ptr()) != 0 {
            let error = GetLastError();
            if error == 2 {
                // ERROR_FILE_NOT_FOUND: entry was never registered.
                return Ok(());
            }
            return Err(format!("remove uninstall key failed (error {error})"));
        }
    }
    Ok(())
}

fn uninstall_entry_exists() -> bool {
    let subkey = wide(UNINSTALL_KEY);
    unsafe {
        let mut key: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return false;
        }
        RegCloseKey(key);
        true
    }
}

/// Self-heals a missing Add/Remove Programs entry for the installed copy.
/// This covers the case where registration failed (or was skipped) during
/// deploy: the next launch of the installed copy — including the boot task —
/// re-registers it instead of leaving the app unlisted. A failure here is
/// non-fatal; the app still runs.
pub fn ensure_uninstall_entry() -> Result<(), String> {
    if uninstall_entry_exists() {
        return Ok(());
    }
    let installed = installed_exe().ok_or_else(|| "LOCALAPPDATA is not available".to_owned())?;
    register_uninstall_entry(&installed)
}

pub fn deploy(
    install_driver_now: bool,
    cpu_enabled: bool,
    gpu_enabled: bool,
) -> Result<DeployReport, String> {
    let mut report = DeployReport {
        messages: Vec::new(),
        warnings: Vec::new(),
    };
    let here = current_exe();
    let installed = installed_exe().ok_or_else(|| "LOCALAPPDATA is not available".to_owned())?;
    let directory = installed
        .parent()
        .ok_or_else(|| "installed path has no parent directory".to_owned())?
        .to_path_buf();
    let me = std::process::id();

    logging::install(&format!("deploy: source {}", here.display()));

    let mut installed_running = false;
    for process in kelv_processes() {
        if process.pid == me {
            continue;
        }
        if process
            .path
            .as_deref()
            .is_some_and(|path| same_path(path, &installed))
        {
            installed_running = true;
        } else {
            let label = process
                .path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| format!("#{}", process.pid));
            if terminate(process.pid) {
                let message = format!("deploy: stopped stale instance ({label})");
                logging::install(&message);
                report.messages.push(message);
            } else {
                let warning = format!("deploy: could not stop stale instance ({label})");
                logging::install(&warning);
                report.warnings.push(warning);
            }
        }
    }

    if installed_running && !same_path(&here, &installed) {
        stop_installed_copy(&installed)?;
        report
            .messages
            .push("deploy: stopped running installed copy".to_owned());
    }

    fs::create_dir_all(&directory)
        .map_err(|error| format!("create {}: {error}", directory.display()))?;
    if !same_path(&here, &installed) {
        if installed.exists() {
            fs::remove_file(&installed)
                .map_err(|error| format!("remove {}: {error}", installed.display()))?;
        }
        fs::copy(&here, &installed).map_err(|error| {
            format!(
                "copy {} to {}: {error}",
                here.display(),
                installed.display()
            )
        })?;
        let message = format!(
            "deploy: copied {} to {}",
            here.display(),
            installed.display()
        );
        logging::install(&message);
        report.messages.push(message);
    }

    match autostart::set(true, Some(&installed)) {
        Ok(()) => {
            let message = format!(
                "deploy: boot task ({}, ONLOGON, highest) registered",
                autostart::TASK_NAME
            );
            logging::install(&message);
            report.messages.push(message);
        }
        Err(error) => {
            let warning = format!("deploy: boot task registration failed: {error}");
            logging::install(&warning);
            report.warnings.push(warning);
        }
    }

    match register_uninstall_entry(&installed) {
        Ok(()) => {
            let message = "deploy: Add/Remove Programs uninstall entry registered".to_owned();
            logging::install(&message);
            report.messages.push(message);
        }
        Err(error) => {
            let warning = format!("deploy: uninstall entry registration failed: {error}");
            logging::install(&warning);
            report.warnings.push(warning);
        }
    }

    if cpu_enabled {
        if let Some(module) = deploy_cpu_module(crate::cpu::host_kind()) {
            let _ = crate::pawnio::load_module(module, true);
            if install_driver_now && !crate::pawnio::is_installed() {
                match crate::pawnio::ensure_installed() {
                    Ok(()) => {
                        let label = crate::pawnio::installed_version_string()
                            .map(|ver| format!("deploy: PawnIO {ver} installed silently"))
                            .unwrap_or_else(|| "deploy: PawnIO installed silently".to_owned());
                        logging::install(&label);
                        report.messages.push(label);
                    }
                    Err(error) => {
                        let warning = format!(
                            "deploy: PawnIO setup skipped ({error}); CPU will show --"
                        );
                        logging::install(&warning);
                        report.warnings.push(warning);
                    }
                }
            }
        }
    }

    if !same_path(&here, &installed) {
        let parameters = launch_parameters(cpu_enabled, gpu_enabled);
        launch(&installed, &directory, parameters.as_deref())?;
        let message = "deploy: started installed copy".to_owned();
        logging::install(&message);
        report.messages.push(message);
    }
    Ok(report)
}

pub fn uninstall() -> Result<DeployReport, String> {
    let mut report = DeployReport {
        messages: Vec::new(),
        warnings: Vec::new(),
    };
    let here = current_exe();
    let installed = installed_exe().ok_or_else(|| "LOCALAPPDATA is not available".to_owned())?;

    let had_task = autostart::is_enabled();
    autostart::set(false, None).map_err(|error| {
        let message = format!("failed to remove boot task: {error}");
        logging::install(&format!("uninstall: {message}"));
        message
    })?;
    crate::settings::remove();
    let message = if had_task {
        format!("uninstall: boot task {} removed", autostart::TASK_NAME)
    } else {
        format!(
            "uninstall: boot task {} was not registered",
            autostart::TASK_NAME
        )
    };
    logging::install(&message);
    report.messages.push(message);

    match remove_uninstall_entry() {
        Ok(()) => {
            let message = "uninstall: Add/Remove Programs entry removed".to_owned();
            logging::install(&message);
            report.messages.push(message);
        }
        Err(error) => {
            let warning = format!("uninstall: uninstall entry removal failed: {error}");
            logging::install(&warning);
            report.warnings.push(warning);
        }
    }

    if installed.exists() {
        if same_path(&here, &installed) {
            // Stop any running tray copy that shares this exe path first.
            if stop_installed_copy(&installed)? {
                report
                    .messages
                    .push("uninstall: stopped running installed copy".to_owned());
            }
            // Remove the extracted LGPL module immediately even though the
            // running exe itself must wait for reboot deletion.
            remove_modules(installed.parent().and_then(Path::parent));
            let target = wide_path(&installed);
            let ok = unsafe {
                MoveFileExW(target.as_ptr(), ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT)
            };
            if ok == 0 {
                return Err(format!(
                    "schedule removal of {} failed (error {})",
                    installed.display(),
                    unsafe { GetLastError() }
                ));
            }
            let message = format!(
                "uninstall: {} scheduled for deletion on reboot",
                installed.display()
            );
            logging::install(&message);
            report.messages.push(message);
            logging::remove_log_directory();
            // Detached helper removes the install folder once this process has
            // exited; the reboot-scheduled deletion above stays as fallback.
            spawn_cleanup_helper(&installed);
            report
                .messages
                .push("uninstall: install folder cleanup scheduled".to_owned());
        } else {
            stop_installed_copy(&installed)?;
            if installed.exists() {
                fs::remove_file(&installed)
                    .map_err(|error| format!("remove {}: {error}", installed.display()))?;
                let message = format!("uninstall: removed {}", installed.display());
                logging::install(&message);
                report.messages.push(message);
            }
            remove_modules(installed.parent().and_then(Path::parent));
            logging::remove_log_directory();
            if let Some(directory) = installed.parent() {
                let _ = fs::remove_dir(directory);
                if let Some(base) = directory.parent() {
                    let _ = fs::remove_dir(base);
                }
            }
        }
    } else {
        remove_modules(app_root_dir().as_deref());
        logging::remove_log_directory();
        if let Some(base) = app_root_dir() {
            let _ = fs::remove_dir(&base);
        }
        report
            .messages
            .push("uninstall: no installed copy found".to_owned());
    }
    Ok(report)
}

/// Spawns a detached `--cleanup` helper from the installed exe. The helper
/// runs after this process exits and removes the exe and install folders
/// that cannot be deleted while the uninstalling process is still running.
fn spawn_cleanup_helper(installed: &Path) {
    let _ = std::process::Command::new(installed)
        .arg("--cleanup")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// `--cleanup` entry point: finishes a self-uninstall by removing the
/// installed exe and its folders. Aborts if the uninstall entry reappears
/// (a reinstall raced the cleanup).
pub fn cleanup_after_uninstall() {
    std::thread::sleep(Duration::from_secs(2));
    if uninstall_entry_exists() {
        return;
    }
    let Some(installed) = installed_exe() else {
        return;
    };
    if installed.exists() {
        let _ = fs::remove_file(&installed);
    }
    remove_modules(installed.parent().and_then(Path::parent));
    logging::remove_log_directory();
    if let Some(directory) = installed.parent() {
        let _ = fs::remove_dir(directory);
        if let Some(base) = directory.parent() {
            let _ = fs::remove_dir(base);
        }
    }
}

/// Only the signed PawnIO module matching the detected CPU vendor may be
/// extracted or loaded. Unsupported CPUs get no module and no PawnIO install.
fn deploy_cpu_module(kind: crate::cpu::CpuKind) -> Option<crate::pawnio::CpuModule> {
    match kind {
        crate::cpu::CpuKind::Amd => Some(crate::pawnio::CpuModule::AmdFamily17),
        crate::cpu::CpuKind::Intel => Some(crate::pawnio::CpuModule::IntelMsr),
        crate::cpu::CpuKind::Unsupported => None,
    }
}

fn remove_modules(base: Option<&Path>) {
    let Some(base) = base else {
        return;
    };
    let modules = base.join("modules");
    for module in [
        crate::pawnio::CpuModule::AmdFamily17,
        crate::pawnio::CpuModule::IntelMsr,
    ] {
        let _ = fs::remove_file(modules.join(module.file_name()));
    }
    let _ = fs::remove_dir(&modules);
}

/// Forwards provider opt-outs to the installed copy started by deploy so the
/// immediate run honors `--no-cpu`/`--no-gpu` (and the `KELV_NO_CPU` environment variable).
fn launch_parameters(cpu_enabled: bool, gpu_enabled: bool) -> Option<String> {
    let mut flags = Vec::new();
    if !cpu_enabled {
        flags.push("--no-cpu");
    }
    if !gpu_enabled {
        flags.push("--no-gpu");
    }
    (!flags.is_empty()).then(|| flags.join(" "))
}

fn launch(exe: &Path, directory: &Path, parameters: Option<&str>) -> Result<(), String> {
    let operation = wide("open");
    let file = wide_path(exe);
    let dir = wide_path(directory);
    let params = parameters.map(wide);
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            params.as_ref().map_or(ptr::null(), |value| value.as_ptr()),
            dir.as_ptr(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(format!(
            "ShellExecuteW failed to start {} (code {})",
            exe.display(),
            result as isize
        ));
    }
    Ok(())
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
    fn same_path_is_case_insensitive_and_ignores_slashes() {
        assert!(same_path(
            Path::new(r"C:\Users\Example\KELV\kelv.exe"),
            Path::new(r"c:/users/example/kelv/KELV.EXE")
        ));
        assert!(!same_path(
            Path::new(r"C:\Users\Example\KELV\kelv.exe"),
            Path::new(r"C:\Users\Example\KELV\other.exe")
        ));
    }

    #[test]
    fn remove_modules_deletes_both_extracted_binaries_and_empty_dir() {
        let base = std::env::temp_dir().join(format!("KELV-modtest-{}", std::process::id()));
        let modules = base.join("modules");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&modules).expect("create modules dir");
        fs::write(modules.join("AMDFamily17.bin"), b"test").expect("write AMD dummy module");
        fs::write(modules.join("IntelMSR.bin"), b"test").expect("write Intel dummy module");

        remove_modules(Some(&base));
        assert!(!modules.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn launch_parameters_forward_provider_opt_outs() {
        assert_eq!(launch_parameters(true, true), None);
        assert_eq!(
            launch_parameters(false, true).as_deref(),
            Some("--no-cpu")
        );
        assert_eq!(
            launch_parameters(true, false).as_deref(),
            Some("--no-gpu")
        );
        assert_eq!(
            launch_parameters(false, false).as_deref(),
            Some("--no-cpu --no-gpu")
        );
    }

    #[test]
    fn deploy_cpu_module_matches_only_supported_cpu_vendor() {
        use crate::cpu::CpuKind;
        use crate::pawnio::CpuModule;

        assert_eq!(
            deploy_cpu_module(CpuKind::Amd),
            Some(CpuModule::AmdFamily17)
        );
        assert_eq!(deploy_cpu_module(CpuKind::Intel), Some(CpuModule::IntelMsr));
        assert_eq!(deploy_cpu_module(CpuKind::Unsupported), None);
    }
}
