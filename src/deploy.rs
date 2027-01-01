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
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, INVALID_HANDLE_VALUE,
    WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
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

#[derive(Debug)]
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

fn installed_process_pids(
    processes: &[ProcessEntry],
    installed: &Path,
    current_pid: u32,
) -> Vec<u32> {
    processes
        .iter()
        .filter(|process| {
            process.pid != current_pid
                && process
                    .path
                    .as_deref()
                    .is_some_and(|path| same_path(path, installed))
        })
        .map(|process| process.pid)
        .collect()
}

fn wait_for_exit(pid: u32, timeout: Duration) -> Result<bool, String> {
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return map_wait_open_error(pid, GetLastError());
        }
        let millis = timeout.as_millis().min(u128::from(u32::MAX)) as u32;
        let status = WaitForSingleObject(handle, millis);
        let last_error = if status == WAIT_FAILED {
            GetLastError()
        } else {
            0
        };
        CloseHandle(handle);
        map_wait_status(pid, status, last_error)
    }
}

fn actionable_stop_hint() -> &'static str {
    "close the running instance or run elevated"
}

fn format_win32_error(error: u32) -> String {
    if error == ERROR_ACCESS_DENIED {
        format!("error {error}: access denied")
    } else {
        format!("error {error}")
    }
}

fn map_wait_open_error(pid: u32, error: u32) -> Result<bool, String> {
    if error == ERROR_INVALID_PARAMETER {
        Ok(true)
    } else if error == ERROR_ACCESS_DENIED {
        Err(format!(
            "cannot monitor installed copy (PID {pid}): access denied; {}",
            actionable_stop_hint()
        ))
    } else {
        Err(format!(
            "cannot open installed copy (PID {pid}) to wait for exit (error {error}); {}",
            actionable_stop_hint()
        ))
    }
}

fn map_wait_status(pid: u32, status: u32, last_error: u32) -> Result<bool, String> {
    match status {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        WAIT_FAILED => Err(format!(
            "waiting for installed copy (PID {pid}) to exit failed ({}); {}",
            format_win32_error(last_error),
            actionable_stop_hint()
        )),
        other => Err(format!(
            "waiting for installed copy (PID {pid}) to exit failed (status {other}); {}",
            actionable_stop_hint()
        )),
    }
}

fn terminate(pid: u32) -> Result<(), String> {
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return map_terminate_open_error(pid, GetLastError());
        }
        if TerminateProcess(handle, 1) == 0 {
            let error = GetLastError();
            CloseHandle(handle);
            return Err(format!(
                "cannot terminate installed copy (PID {pid}) (error {error}); {}",
                actionable_stop_hint()
            ));
        }
        let status = WaitForSingleObject(handle, 2000);
        let last_error = if status == WAIT_FAILED {
            GetLastError()
        } else {
            0
        };
        CloseHandle(handle);
        map_terminate_wait_status(pid, status, last_error)
    }
}

fn map_terminate_open_error(pid: u32, error: u32) -> Result<(), String> {
    if error == ERROR_INVALID_PARAMETER {
        Ok(())
    } else if error == ERROR_ACCESS_DENIED {
        Err(format!(
            "cannot stop installed copy (PID {pid}): access denied; {}",
            actionable_stop_hint()
        ))
    } else {
        Err(format!(
            "cannot open installed copy (PID {pid}) to stop it (error {error}); {}",
            actionable_stop_hint()
        ))
    }
}

fn map_terminate_wait_status(pid: u32, status: u32, last_error: u32) -> Result<(), String> {
    if status == WAIT_OBJECT_0 {
        Ok(())
    } else if status == WAIT_TIMEOUT {
        Err(format!(
            "installed copy (PID {pid}) did not exit after termination within 2 s; {}",
            actionable_stop_hint()
        ))
    } else if status == WAIT_FAILED {
        Err(format!(
            "waiting for terminated installed copy (PID {pid}) failed ({}); {}",
            format_win32_error(last_error),
            actionable_stop_hint()
        ))
    } else {
        Err(format!(
            "waiting for terminated installed copy (PID {pid}) failed (status {status}); {}",
            actionable_stop_hint()
        ))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum StopOutcome {
    NotRunning,
    Graceful,
    Terminated,
}

/// Asks the installed tray copy to close through its normal WM_CLOSE shutdown
/// path (so worker join and clean shutdown run), falling back to termination
/// only if it does not exit in time. Any inability to monitor or stop the
/// installed copy is returned as an error so callers abort file replacement.
fn stop_installed_copy(installed: &Path) -> Result<bool, String> {
    let targets = installed_process_pids(&kelv_processes(), installed, std::process::id());
    let outcome = stop_targets(
        targets,
        Duration::from_secs(4),
        &mut || unsafe {
            let class = wide(TRAY_CLASS);
            let window = FindWindowW(class.as_ptr(), ptr::null());
            if !window.is_null() {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        },
        &mut |pid, timeout| wait_for_exit(pid, timeout),
        &mut terminate,
    )?;
    match outcome {
        StopOutcome::NotRunning => Ok(false),
        StopOutcome::Graceful => {
            logging::install("deploy: stopped running installed copy gracefully");
            Ok(true)
        }
        StopOutcome::Terminated => {
            logging::install("deploy: running installed copy did not close in time; terminated");
            Ok(true)
        }
    }
}

/// Graceful-close-then-terminate ordering for the installed copy. `notify`
/// posts the close request, `wait_exit` polls each PID with a timeout, and
/// `terminate` forcibly ends any PID still running after `grace`. Errors from
/// either wait or terminate propagate immediately so the caller aborts.
fn stop_targets(
    targets: Vec<u32>,
    grace: Duration,
    notify: &mut dyn FnMut(),
    wait_exit: &mut dyn FnMut(u32, Duration) -> Result<bool, String>,
    terminate: &mut dyn FnMut(u32) -> Result<(), String>,
) -> Result<StopOutcome, String> {
    if targets.is_empty() {
        return Ok(StopOutcome::NotRunning);
    }
    notify();
    let deadline = Instant::now() + grace;
    let mut remaining = targets;
    while !remaining.is_empty() && Instant::now() < deadline {
        let mut still_running = Vec::new();
        for pid in remaining {
            if !wait_exit(pid, Duration::from_millis(100))? {
                still_running.push(pid);
            }
        }
        remaining = still_running;
    }
    if remaining.is_empty() {
        return Ok(StopOutcome::Graceful);
    }
    for pid in remaining {
        terminate(pid)?;
    }
    Ok(StopOutcome::Terminated)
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

/// Side effects of a deploy that tests replace with an isolated fake. The
/// production implementation uses the scheduled task, HKCU uninstall entry,
/// process snapshot and `ShellExecuteW`.
trait DeployHost {
    /// Whether a process at the installed path (other than this one) is running.
    fn installed_running(&mut self, installed: &Path) -> bool;
    /// Requests the installed copy to close, escalating to termination.
    fn stop_copy(&mut self, installed: &Path) -> Result<bool, String>;
    fn register_autostart(&mut self, installed: &Path) -> Result<(), String>;
    fn register_uninstall(&mut self, installed: &Path) -> Result<(), String>;
    fn launch(
        &mut self,
        installed: &Path,
        directory: &Path,
        parameters: Option<&str>,
    ) -> Result<(), String>;
}

struct SystemDeployHost;

impl DeployHost for SystemDeployHost {
    fn installed_running(&mut self, installed: &Path) -> bool {
        !installed_process_pids(&kelv_processes(), installed, std::process::id()).is_empty()
    }

    fn stop_copy(&mut self, installed: &Path) -> Result<bool, String> {
        stop_installed_copy(installed)
    }

    fn register_autostart(&mut self, installed: &Path) -> Result<(), String> {
        autostart::set(true, Some(installed))
    }

    fn register_uninstall(&mut self, installed: &Path) -> Result<(), String> {
        register_uninstall_entry(installed)
    }

    fn launch(
        &mut self,
        installed: &Path,
        directory: &Path,
        parameters: Option<&str>,
    ) -> Result<(), String> {
        launch(installed, directory, parameters)
    }
}

/// Installs/updates the app and starts the installed copy. When
/// `install_driver_now` is true and the CPU is supported, PawnIO is installed
/// during deploy before the installed copy launches.
pub fn deploy(
    install_driver_now: bool,
    cpu_enabled: bool,
    gpu_enabled: bool,
) -> Result<DeployReport, String> {
    let here = current_exe();
    let installed = installed_exe().ok_or_else(|| "LOCALAPPDATA is not available".to_owned())?;
    deploy_with(
        &mut SystemDeployHost,
        &here,
        &installed,
        install_driver_now,
        cpu_enabled,
        gpu_enabled,
        &mut |message| logging::install(message),
    )
}

/// Deploy flow split from the concrete host so the ordering (stop the running
/// installed copy before replacing its file, then register and launch) can be
/// tested without touching the real install, task, registry or processes.
fn deploy_with(
    host: &mut dyn DeployHost,
    here: &Path,
    installed: &Path,
    install_driver_now: bool,
    cpu_enabled: bool,
    gpu_enabled: bool,
    log: &mut dyn FnMut(&str),
) -> Result<DeployReport, String> {
    let mut report = DeployReport {
        messages: Vec::new(),
        warnings: Vec::new(),
    };
    let directory = installed
        .parent()
        .ok_or_else(|| "installed path has no parent directory".to_owned())?
        .to_path_buf();

    log(&format!("deploy: source {}", here.display()));

    // Never terminate unrelated kelv.exe copies (dev builds, dist copies,
    // another directory). Only the installed copy at the target path may be
    // stopped, and only when this process is about to replace it.
    if !same_path(here, installed) && host.installed_running(installed) && host.stop_copy(installed)? {
        report
            .messages
            .push("deploy: stopped running installed copy".to_owned());
    }

    fs::create_dir_all(&directory)
        .map_err(|error| format!("create {}: {error}", directory.display()))?;
    if !same_path(here, installed) {
        if installed.exists() {
            fs::remove_file(installed)
                .map_err(|error| format!("remove {}: {error}", installed.display()))?;
        }
        fs::copy(here, installed).map_err(|error| {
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
        log(&message);
        report.messages.push(message);
    }

    match host.register_autostart(installed) {
        Ok(()) => {
            let message = format!(
                "deploy: boot task ({}, ONLOGON, highest) registered",
                autostart::TASK_NAME
            );
            log(&message);
            report.messages.push(message);
        }
        Err(error) => {
            let warning = format!("deploy: boot task registration failed: {error}");
            log(&warning);
            report.warnings.push(warning);
        }
    }

    match host.register_uninstall(installed) {
        Ok(()) => {
            let message = "deploy: Add/Remove Programs uninstall entry registered".to_owned();
            log(&message);
            report.messages.push(message);
        }
        Err(error) => {
            let warning = format!("deploy: uninstall entry registration failed: {error}");
            log(&warning);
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
                        log(&label);
                        report.messages.push(label);
                    }
                    Err(error) => {
                        let warning = format!(
                            "deploy: PawnIO setup skipped ({error}); CPU will show --"
                        );
                        log(&warning);
                        report.warnings.push(warning);
                    }
                }
            }
        }
    }

    if !same_path(here, installed) {
        let parameters = launch_parameters(cpu_enabled, gpu_enabled);
        host.launch(installed, &directory, parameters.as_deref())?;
        let message = "deploy: started installed copy".to_owned();
        log(&message);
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
            // Remove the extracted CPU module immediately even though the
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
            disable_logging_and_remove_logs();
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
            disable_logging_and_remove_logs();
            if let Some(directory) = installed.parent() {
                let _ = fs::remove_dir(directory);
                if let Some(base) = directory.parent() {
                    let _ = fs::remove_dir(base);
                }
            }
        }
    } else {
        remove_modules(app_root_dir().as_deref());
        disable_logging_and_remove_logs();
        if let Some(base) = app_root_dir() {
            let _ = fs::remove_dir(&base);
        }
        report
            .messages
            .push("uninstall: no installed copy found".to_owned());
    }
    Ok(report)
}

/// Flushes and disables file logging before uninstall removes the persistent
/// logs and starts the detached helper. The temp sweep runs here so neither
/// the exiting uninstaller nor the helper needs to touch `%TEMP%\KELV` again
/// through logger cleanup.
fn disable_logging_and_remove_logs() {
    logging::disable_and_flush();
    logging::remove_log_directory();
    logging::sweep_temp_artifacts();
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
    logging::disable_and_flush();
    cleanup_after_uninstall_with(
        Duration::from_secs(2),
        &|| uninstall_entry_exists(),
        installed_exe(),
        &|| logging::remove_log_directory(),
    );
}

/// Cleanup body split from the real registry, clock and logging directory so
/// the reinstall-race guard and folder removal can be tested against temp
/// directories without touching the host installation.
fn cleanup_after_uninstall_with(
    delay: Duration,
    uninstall_entry_present: &dyn Fn() -> bool,
    installed: Option<PathBuf>,
    remove_logs: &dyn Fn(),
) {
    std::thread::sleep(delay);
    if uninstall_entry_present() {
        return;
    }
    let Some(installed) = installed else {
        return;
    };
    if installed.exists() {
        let _ = fs::remove_file(&installed);
    }
    remove_modules(installed.parent().and_then(Path::parent));
    remove_logs();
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
    fn installed_process_selection_matches_only_target_path_and_skips_current_pid() {
        let installed = Path::new(r"C:\Users\Example\AppData\Local\KELV\app\kelv.exe");
        let processes = vec![
            ProcessEntry {
                pid: 11,
                path: Some(PathBuf::from(
                    r"c:/users/example/AppData/Local/KELV/app/KELV.EXE",
                )),
            },
            ProcessEntry {
                pid: 12,
                path: Some(PathBuf::from(
                    r"C:\Users\Example\AppData\Local\KELV\app\kelv.exe",
                )),
            },
            ProcessEntry {
                pid: 13,
                path: Some(PathBuf::from(r"C:\dev\kelv\target\debug\kelv.exe")),
            },
            ProcessEntry {
                pid: 14,
                path: Some(PathBuf::from(r"C:\dev\kelv\dist\kelv.exe")),
            },
            ProcessEntry {
                pid: 15,
                path: None,
            },
        ];

        assert_eq!(installed_process_pids(&processes, installed, 12), vec![11]);
    }

    #[test]
    fn wait_and_terminate_error_mapping_propagates_denied_and_timeout_failures() {
        assert_eq!(map_wait_open_error(42, ERROR_INVALID_PARAMETER), Ok(true));
        let error = map_wait_open_error(42, ERROR_ACCESS_DENIED).unwrap_err();
        assert!(error.contains("access denied"));
        assert!(error.contains("close the running instance or run elevated"));
        assert_eq!(map_wait_status(42, WAIT_TIMEOUT, 0), Ok(false));
        assert_eq!(map_wait_status(42, WAIT_OBJECT_0, 0), Ok(true));
        let error = map_wait_status(42, WAIT_FAILED, ERROR_ACCESS_DENIED).unwrap_err();
        assert!(error.contains("access denied"));
        let error = map_wait_open_error(42, 6).unwrap_err();
        assert!(error.contains("error 6"));

        let error = map_terminate_open_error(42, ERROR_ACCESS_DENIED).unwrap_err();
        assert!(error.contains("access denied"));
        assert_eq!(
            map_terminate_open_error(42, ERROR_INVALID_PARAMETER),
            Ok(())
        );
        let error = map_terminate_wait_status(42, WAIT_TIMEOUT, 0).unwrap_err();
        assert!(error.contains("did not exit after termination"));
        let error = map_terminate_wait_status(42, WAIT_FAILED, ERROR_ACCESS_DENIED).unwrap_err();
        assert!(error.contains("error 5"));
        assert_eq!(map_terminate_wait_status(42, WAIT_OBJECT_0, 0), Ok(()));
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

    // ---- live process-control tests (disposable child processes only) ----

    fn spawn_sleeper() -> std::process::Child {
        let mut cmd = std::process::Command::new("cmd.exe");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.spawn().expect("spawn disposable child process")
    }

    #[test]
    fn wait_for_exit_reports_live_timeout_then_exit_after_terminate() {
        let mut child = spawn_sleeper();
        let pid = child.id();

        assert_eq!(
            wait_for_exit(pid, Duration::from_millis(50)),
            Ok(false),
            "a running child must report a timeout, not exit"
        );
        terminate(pid).expect("terminate disposable child");
        assert_eq!(
            wait_for_exit(pid, Duration::from_secs(2)),
            Ok(true),
            "terminated child must be reported as exited"
        );
        // Reaping keeps the test tidy; the process already exited.
        let _ = child.wait();
        // A PID that cannot exist (OpenProcess reports ERROR_INVALID_PARAMETER)
        // is treated as already exited, matching the mapping tested above.
        assert_eq!(
            wait_for_exit(u32::MAX - 1, Duration::from_millis(0)),
            Ok(true)
        );
    }

    #[test]
    fn wait_for_exit_after_graceful_child_exit_returns_true() {
        let mut child = spawn_sleeper();
        let pid = child.id();
        assert_eq!(wait_for_exit(pid, Duration::from_millis(20)), Ok(false));
        child.kill().expect("kill disposable child");
        let _ = child.wait();
        assert_eq!(wait_for_exit(pid, Duration::from_secs(2)), Ok(true));
    }

    #[test]
    fn stop_targets_orders_graceful_wait_then_terminate_and_propagates_errors() {
        // Graceful exit: notify once, then the child exits on the first poll.
        let mut notified = 0usize;
        let mut terminated = Vec::new();
        let mut polls = 0usize;
        let outcome = stop_targets(
            vec![42],
            Duration::from_secs(1),
            &mut || notified += 1,
            &mut |pid, _| {
                assert_eq!(pid, 42);
                polls += 1;
                Ok(true)
            },
            &mut |pid| {
                terminated.push(pid);
                Ok(())
            },
        )
        .expect("graceful stop");
        assert_eq!(outcome, StopOutcome::Graceful);
        assert_eq!(notified, 1);
        assert_eq!(polls, 1);
        assert!(terminated.is_empty(), "terminate must not run after graceful exit");

        // Timeout: polling never reports exit, so the PID is terminated after
        // the grace window.
        let mut notified = 0usize;
        let mut terminated = Vec::new();
        let mut polls = 0usize;
        let outcome = stop_targets(
            vec![7, 8],
            Duration::from_millis(30),
            &mut || notified += 1,
            &mut |_, _| {
                polls += 1;
                Ok(false)
            },
            &mut |pid| {
                terminated.push(pid);
                Ok(())
            },
        )
        .expect("forced stop");
        assert_eq!(outcome, StopOutcome::Terminated);
        assert_eq!(notified, 1);
        assert!(polls >= 2);
        assert_eq!(terminated, vec![7, 8]);

        // No targets: nothing is notified or waited on.
        let outcome = stop_targets(
            Vec::new(),
            Duration::from_secs(1),
            &mut || panic!("notify must not run with no targets"),
            &mut |_, _| panic!("wait must not run with no targets"),
            &mut |_| panic!("terminate must not run with no targets"),
        )
        .expect("empty target list");
        assert_eq!(outcome, StopOutcome::NotRunning);

        // A wait error (for example access denied) propagates before terminate.
        let error = stop_targets(
            vec![99],
            Duration::from_secs(1),
            &mut || {},
            &mut |_, _| Err("cannot monitor installed copy".to_owned()),
            &mut |_| panic!("terminate must not run after a wait error"),
        )
        .unwrap_err();
        assert!(error.contains("cannot monitor"));

        // A terminate error propagates instead of reporting success.
        let error = stop_targets(
            vec![5, 6],
            Duration::from_millis(10),
            &mut || {},
            &mut |_, _| Ok(false),
            &mut |pid| {
                if pid == 6 {
                    Err("cannot terminate installed copy".to_owned())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        assert!(error.contains("cannot terminate"));
    }

    fn temp_deploy_dir(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "KELV-deploy-test-{}-{label}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp deploy dir");
        dir
    }

    #[derive(Default)]
    struct FakeHost {
        running: bool,
        stop_result: Option<Result<bool, String>>,
        autostart_result: Option<Result<(), String>>,
        uninstall_result: Option<Result<(), String>>,
        launch_error: bool,
        events: Vec<String>,
        launched: Vec<(PathBuf, Option<String>)>,
    }

    impl DeployHost for FakeHost {
        fn installed_running(&mut self, _installed: &Path) -> bool {
            self.events.push("check_running".to_owned());
            self.running
        }

        fn stop_copy(&mut self, _installed: &Path) -> Result<bool, String> {
            self.events.push("stop_copy".to_owned());
            self.stop_result.take().unwrap_or(Ok(self.running))
        }

        fn register_autostart(&mut self, _installed: &Path) -> Result<(), String> {
            self.events.push("register_autostart".to_owned());
            self.autostart_result.take().unwrap_or(Ok(()))
        }

        fn register_uninstall(&mut self, _installed: &Path) -> Result<(), String> {
            self.events.push("register_uninstall".to_owned());
            self.uninstall_result.take().unwrap_or(Ok(()))
        }

        fn launch(
            &mut self,
            installed: &Path,
            _directory: &Path,
            parameters: Option<&str>,
        ) -> Result<(), String> {
            self.events.push("launch".to_owned());
            self.launched
                .push((installed.to_path_buf(), parameters.map(str::to_owned)));
            if self.launch_error {
                Err("ShellExecuteW failed to start".to_owned())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn deploy_stops_running_copy_before_replacing_and_launches_after_registering() {
        let root = temp_deploy_dir("flow");
        let source_dir = root.join("dist");
        let install_dir = root.join("KELV").join("app");
        fs::create_dir_all(&source_dir).expect("create source dir");
        let here = source_dir.join("kelv.exe");
        let installed = install_dir.join("kelv.exe");
        fs::write(&here, b"new build").expect("write source exe");
        fs::create_dir_all(&install_dir).expect("create install dir");
        fs::write(&installed, b"old build").expect("write old installed exe");

        let mut host = FakeHost {
            running: true,
            ..FakeHost::default()
        };
        let mut logs = Vec::new();
        let report = deploy_with(
            &mut host,
            &here,
            &installed,
            false,
            false,
            true,
            &mut |message| logs.push(message.to_owned()),
        )
        .expect("deploy flow");

        assert_eq!(
            host.events,
            [
                "check_running",
                "stop_copy",
                "register_autostart",
                "register_uninstall",
                "launch"
            ]
        );
        // The running copy must be stopped before the installed file is
        // replaced; checking afterwards would let replacement hit a live exe.
        assert!(host.events.iter().position(|e| e == "stop_copy") < host.events.iter().position(|e| e == "launch"));
        assert_eq!(fs::read(&installed).expect("read installed"), b"new build");
        assert_eq!(host.launched.len(), 1);
        assert_eq!(host.launched[0].0, installed);
        assert_eq!(host.launched[0].1.as_deref(), Some("--no-cpu"));
        assert!(report
            .messages
            .iter()
            .any(|message| message == "deploy: stopped running installed copy"));
        assert!(report
            .messages
            .iter()
            .any(|message| message == "deploy: started installed copy"));
        assert!(report.warnings.is_empty());
        assert!(logs.iter().any(|line| line.contains("copied")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deploy_from_installed_copy_does_not_stop_itself_copy_or_launch() {
        let root = temp_deploy_dir("self");
        let install_dir = root.join("KELV").join("app");
        fs::create_dir_all(&install_dir).expect("create install dir");
        let installed = install_dir.join("kelv.exe");
        fs::write(&installed, b"same file").expect("write installed exe");

        let mut host = FakeHost {
            running: true,
            ..FakeHost::default()
        };
        let report = deploy_with(
            &mut host,
            &installed,
            &installed,
            true,
            false,
            false,
            &mut |_| {},
        )
        .expect("in-place deploy");
        assert_eq!(
            host.events,
            ["register_autostart", "register_uninstall"],
            "in-place deploy must not stop the running copy or launch another"
        );
        assert_eq!(fs::read(&installed).expect("read installed"), b"same file");
        assert!(report.warnings.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deploy_aborts_before_writing_when_stop_fails() {
        let root = temp_deploy_dir("stop-fail");
        let source_dir = root.join("dist");
        let install_dir = root.join("KELV").join("app");
        fs::create_dir_all(&source_dir).expect("create source dir");
        fs::create_dir_all(&install_dir).expect("create install dir");
        let here = source_dir.join("kelv.exe");
        let installed = install_dir.join("kelv.exe");
        fs::write(&here, b"new build").expect("write source exe");
        fs::write(&installed, b"old build").expect("write old installed exe");

        let mut host = FakeHost {
            running: true,
            stop_result: Some(Err("cannot monitor installed copy (PID 5): access denied".to_owned())),
            ..FakeHost::default()
        };
        let error = deploy_with(
            &mut host,
            &here,
            &installed,
            false,
            true,
            true,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("access denied"));
        assert_eq!(host.events, ["check_running", "stop_copy"]);
        // Aborting before the copy step must leave the old install untouched.
        assert_eq!(fs::read(&installed).expect("read installed"), b"old build");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deploy_reports_autostart_and_uninstall_warnings_and_launch_failure() {
        let root = temp_deploy_dir("warnings");
        let source_dir = root.join("dist");
        let install_dir = root.join("KELV").join("app");
        fs::create_dir_all(&source_dir).expect("create source dir");
        let here = source_dir.join("kelv.exe");
        let installed = install_dir.join("kelv.exe");
        fs::write(&here, b"new build").expect("write source exe");

        let mut host = FakeHost {
            running: false,
            autostart_result: Some(Err("schtasks failed".to_owned())),
            uninstall_result: Some(Err("registry denied".to_owned())),
            launch_error: true,
            ..FakeHost::default()
        };
        let error = deploy_with(
            &mut host,
            &here,
            &installed,
            false,
            true,
            false,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("ShellExecuteW failed to start"), "{error}");
        // The copy still landed; launch failure is reported as an error.
        assert_eq!(fs::read(&installed).expect("read installed"), b"new build");

        let mut host = FakeHost {
            running: false,
            autostart_result: Some(Err("schtasks failed".to_owned())),
            uninstall_result: Some(Err("registry denied".to_owned())),
            ..FakeHost::default()
        };
        fs::remove_file(&installed).expect("reset installed");
        let report = deploy_with(
            &mut host,
            &here,
            &installed,
            false,
            true,
            false,
            &mut |_| {},
        )
        .expect("deploy with warnings");
        assert_eq!(report.warnings.len(), 2);
        assert!(report.warnings[0].contains("boot task registration failed"));
        assert!(report.warnings[1].contains("uninstall entry registration failed"));
        assert!(host.events.contains(&"launch".to_owned()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_aborts_when_uninstall_entry_reappeared() {
        let root = temp_deploy_dir("race");
        let install_dir = root.join("KELV").join("app");
        let modules = root.join("KELV").join("modules");
        fs::create_dir_all(&install_dir).expect("create install dir");
        fs::create_dir_all(&modules).expect("create modules dir");
        let installed = install_dir.join("kelv.exe");
        fs::write(&installed, b"installed").expect("write installed exe");
        fs::write(modules.join("IntelMSR.bin"), b"module").expect("write module");

        let removed_logs = std::cell::Cell::new(0u32);
        cleanup_after_uninstall_with(
            Duration::ZERO,
            &|| true, // a reinstall re-created the uninstall entry
            Some(installed.clone()),
            &|| removed_logs.set(removed_logs.get() + 1),
        );
        assert!(installed.exists(), "cleanup must not delete a reinstalled copy");
        assert!(modules.join("IntelMSR.bin").exists());
        assert_eq!(removed_logs.get(), 0);

        // With the entry gone, cleanup removes the exe, module, logs and folders.
        cleanup_after_uninstall_with(
            Duration::ZERO,
            &|| false,
            Some(installed.clone()),
            &|| removed_logs.set(removed_logs.get() + 1),
        );
        assert!(!installed.exists(), "cleanup must remove the installed exe");
        assert!(!modules.exists(), "cleanup must remove extracted modules");
        assert_eq!(removed_logs.get(), 1);
        assert!(!root.join("KELV").exists(), "cleanup must remove empty folders");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_without_installed_copy_is_a_no_op() {
        let root = temp_deploy_dir("no-install");
        let removed_logs = std::cell::Cell::new(0u32);
        cleanup_after_uninstall_with(
            Duration::ZERO,
            &|| false,
            None,
            &|| removed_logs.set(removed_logs.get() + 1),
        );
        assert_eq!(removed_logs.get(), 0);
        assert!(root.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
