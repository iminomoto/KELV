//! Small raw-Win32 tray host: hidden message window, embedded app icon,
//! theme-aware tray icon (white mark on dark taskbars, black on light),
//! popup menu. No GUI framework and no per-frame UI work.

use crate::app::Control;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, POINT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const TRAY_CLASS: &str = "KELVTray";
const WM_TRAY: u32 = WM_APP + 1;
const TIMER_STATUS: usize = 1;
const ID_ZEN: usize = 1001;
const ID_PAUSE: usize = 1002;
const ID_BRIGHTNESS_UP: usize = 1003;
const ID_BRIGHTNESS_DOWN: usize = 1004;
const ID_AUTOSTART: usize = 1005;
const ID_EXIT: usize = 1006;
const ID_GRAPH: usize = 1007;
const APP_ICON_GROUP: u32 = 1;
const TRAY_DARK_ICON_GROUP: u32 = 2; // white mark for dark taskbars
const TRAY_LIGHT_ICON_GROUP: u32 = 3; // black mark for light taskbars

static CONTROL: OnceLock<Control> = OnceLock::new();
static TRAY_WINDOW: AtomicIsize = AtomicIsize::new(0);
static TRAY_ICON_DARK: AtomicIsize = AtomicIsize::new(0);
static TRAY_ICON_LIGHT: AtomicIsize = AtomicIsize::new(0);
static TRAY_DARK_THEME: AtomicBool = AtomicBool::new(false);
static AUTOSTART_CHECKED: AtomicBool = AtomicBool::new(false);
static LAST_TIP: Mutex<String> = Mutex::new(String::new());

pub fn run(control: Control) -> Result<(), String> {
    CONTROL
        .set(control)
        .map_err(|_| "tray control already initialized".to_owned())?;
    crate::console::install();
    AUTOSTART_CHECKED.store(crate::autostart::is_enabled(), Ordering::Release);

    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        if instance.is_null() {
            return Err("GetModuleHandleW failed".to_owned());
        }
        let (icon, owned_icon) = load_app_icon(instance);
        let class_name = wide(TRAY_CLASS);
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: icon,
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            if owned_icon {
                DestroyIcon(icon);
            }
            return Err("RegisterClassW failed".to_owned());
        }

        let window_name = wide("KELV");
        let window = CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_name.as_ptr(),
            0,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if window.is_null() {
            if owned_icon {
                DestroyIcon(icon);
            }
            return Err("CreateWindowExW failed".to_owned());
        }
        TRAY_WINDOW.store(window as isize, Ordering::Release);

        let dark_tray = load_icon_group(instance, TRAY_DARK_ICON_GROUP);
        let light_tray = load_icon_group(instance, TRAY_LIGHT_ICON_GROUP);
        TRAY_ICON_DARK.store(
            dark_tray.map_or(0, |handle| handle as isize),
            Ordering::Release,
        );
        TRAY_ICON_LIGHT.store(
            light_tray.map_or(0, |handle| handle as isize),
            Ordering::Release,
        );

        let (tray_icon, dark_theme) = select_tray_icon(icon);
        TRAY_DARK_THEME.store(dark_theme, Ordering::Release);
        if !add_tray_icon(window, tray_icon) {
            DestroyWindow(window);
            release_icons(dark_tray, light_tray, icon, owned_icon);
            return Err("Shell_NotifyIconW(NIM_ADD) failed".to_owned());
        }
        update_tooltip(window);
        SetTimer(window, TIMER_STATUS, 1000, None);

        // A very early console-close event may have requested shutdown before
        // the window existed. Honor it rather than entering a live message loop.
        if CONTROL.get().is_some_and(|control| !control.running()) {
            DestroyWindow(window);
            release_icons(dark_tray, light_tray, icon, owned_icon);
            return Ok(());
        }

        let mut message: MSG = std::mem::zeroed();
        loop {
            let result = GetMessageW(&mut message, ptr::null_mut(), 0, 0);
            if result == 0 || result == -1 {
                break;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        release_icons(dark_tray, light_tray, icon, owned_icon);
        Ok(())
    }
}

unsafe fn load_icon_group(instance: HINSTANCE, group_id: u32) -> Option<HICON> {
    let width = GetSystemMetrics(SM_CXSMICON);
    let height = GetSystemMetrics(SM_CYSMICON);
    let icon = LoadImageW(
        instance,
        ptr::without_provenance::<u16>(group_id as usize),
        IMAGE_ICON,
        width,
        height,
        LR_DEFAULTCOLOR,
    );
    if icon.is_null() {
        None
    } else {
        Some(icon)
    }
}

unsafe fn load_app_icon(instance: HINSTANCE) -> (HICON, bool) {
    // The resource object embeds the application icon group as resource ID 1.
    if let Some(custom) = load_icon_group(instance, APP_ICON_GROUP) {
        return (custom, true);
    }
    (LoadIconW(ptr::null_mut(), IDI_APPLICATION), false)
}

/// The Windows taskbar follows `SystemUsesLightTheme` (separate from the app
/// theme). Missing values default to the light taskbar.
fn system_uses_light_theme() -> bool {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("SystemUsesLightTheme");
    let mut uses_light = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&mut uses_light as *mut u32).cast(),
            &mut size,
        )
    };
    status != 0 || uses_light != 0
}

fn select_tray_icon(fallback: HICON) -> (HICON, bool) {
    let dark_theme = !system_uses_light_theme();
    let stored = if dark_theme {
        TRAY_ICON_DARK.load(Ordering::Acquire)
    } else {
        TRAY_ICON_LIGHT.load(Ordering::Acquire)
    };
    let themed = stored as HICON;
    (if themed.is_null() { fallback } else { themed }, dark_theme)
}

unsafe fn refresh_tray_icon(window: HWND) -> bool {
    let dark_theme = !system_uses_light_theme();
    if TRAY_DARK_THEME.load(Ordering::Acquire) == dark_theme {
        return true;
    }
    let stored = if dark_theme {
        TRAY_ICON_DARK.load(Ordering::Acquire)
    } else {
        TRAY_ICON_LIGHT.load(Ordering::Acquire)
    };
    if stored == 0 {
        return false;
    }
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON,
        hIcon: stored as HICON,
        ..std::mem::zeroed()
    };
    if Shell_NotifyIconW(NIM_MODIFY, &data) == 0 {
        return false;
    }
    TRAY_DARK_THEME.store(dark_theme, Ordering::Release);
    true
}

unsafe fn release_icons(
    dark: Option<HICON>,
    light: Option<HICON>,
    app_icon: HICON,
    app_owned: bool,
) {
    TRAY_ICON_DARK.store(0, Ordering::Release);
    TRAY_ICON_LIGHT.store(0, Ordering::Release);
    if let Some(handle) = dark {
        DestroyIcon(handle);
    }
    if let Some(handle) = light {
        DestroyIcon(handle);
    }
    if app_owned {
        DestroyIcon(app_icon);
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match message {
        WM_TRAY => {
            let mouse = lparam as u32 & 0xFFFF;
            if mouse == WM_RBUTTONUP || mouse == WM_LBUTTONUP {
                show_menu(window);
            }
            0
        }
        WM_TIMER if wparam == TIMER_STATUS => {
            update_tooltip(window);
            0
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            refresh_tray_icon(window);
            0
        }
        WM_DESTROY => {
            TRAY_WINDOW.store(0, Ordering::Release);
            remove_tray_icon(window);
            KillTimer(window, TIMER_STATUS);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

/// Called by the console-control callback on its Windows-owned thread.
pub fn request_shutdown() {
    if let Some(control) = CONTROL.get() {
        control.exit();
    }
    let window = TRAY_WINDOW.load(Ordering::Acquire);
    if window != 0 {
        unsafe {
            PostMessageW(window as HWND, WM_CLOSE, 0, 0);
        }
    }
}

unsafe fn show_menu(window: HWND) {
    let Some(control) = CONTROL.get() else {
        return;
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    let header = wide(&format!("KELV v{VERSION}"));
    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, header.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    let zen_flags = MF_STRING | if control.zen() { MF_CHECKED } else { 0 };
    let zen_label = wide("Zen mode");
    AppendMenuW(menu, zen_flags, ID_ZEN, zen_label.as_ptr());

    let graph_flags = MF_STRING | if control.graph() { MF_CHECKED } else { 0 };
    let graph_label = wide("Graph view");
    AppendMenuW(menu, graph_flags, ID_GRAPH, graph_label.as_ptr());

    let pause_label = wide(if control.paused() {
        "Resume stream"
    } else {
        "Pause stream"
    });
    AppendMenuW(menu, MF_STRING, ID_PAUSE, pause_label.as_ptr());

    let brightness_up = wide("Brightness +");
    AppendMenuW(menu, MF_STRING, ID_BRIGHTNESS_UP, brightness_up.as_ptr());
    let brightness_down = wide("Brightness −");
    AppendMenuW(
        menu,
        MF_STRING,
        ID_BRIGHTNESS_DOWN,
        brightness_down.as_ptr(),
    );

    let autostart_flags = MF_STRING
        | if AUTOSTART_CHECKED.load(Ordering::Acquire) {
            MF_CHECKED
        } else {
            0
        };
    let autostart_label = wide("Start with Windows");
    AppendMenuW(
        menu,
        autostart_flags,
        ID_AUTOSTART,
        autostart_label.as_ptr(),
    );

    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    let exit_label = wide("Exit");
    AppendMenuW(menu, MF_STRING, ID_EXIT, exit_label.as_ptr());

    let mut point: POINT = std::mem::zeroed();
    GetCursorPos(&mut point);
    SetForegroundWindow(window);
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        point.x,
        point.y,
        0,
        window,
        ptr::null(),
    ) as usize;
    DestroyMenu(menu);
    PostMessageW(window, WM_NULL, 0, 0);

    match command {
        ID_ZEN => control.toggle_zen(),
        ID_GRAPH => control.toggle_graph(),
        ID_PAUSE => control.toggle_pause(),
        ID_BRIGHTNESS_UP => control.brightness(1),
        ID_BRIGHTNESS_DOWN => control.brightness(-1),
        ID_AUTOSTART => toggle_autostart(),
        ID_EXIT => {
            control.exit();
            DestroyWindow(window);
        }
        _ => {}
    }
}

fn toggle_autostart() {
    let target = !crate::autostart::is_enabled();
    if let Err(error) = crate::autostart::set(target, None) {
        crate::logging::install(&format!(
            "autostart {} failed: {error}",
            if target { "enable" } else { "disable" }
        ));
    }
    AUTOSTART_CHECKED.store(crate::autostart::is_enabled(), Ordering::Release);
}

unsafe fn add_tray_icon(window: HWND, icon: HICON) -> bool {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..std::mem::zeroed()
    };
    set_tip(&mut data, &format!("KELV v{VERSION} - starting"));
    Shell_NotifyIconW(NIM_ADD, &data) != 0
}

unsafe fn update_tooltip(window: HWND) {
    let status = CONTROL
        .get()
        .map(Control::status)
        .unwrap_or_else(|| "unknown".to_owned());
    let tip = format!("KELV v{VERSION} - {status}");
    {
        let Ok(mut last) = LAST_TIP.lock() else {
            return;
        };
        if *last == tip {
            return;
        }
        *last = tip.clone();
    }
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_TIP,
        ..std::mem::zeroed()
    };
    set_tip(&mut data, &tip);
    Shell_NotifyIconW(NIM_MODIFY, &data);
}

unsafe fn remove_tray_icon(window: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..std::mem::zeroed()
    };
    Shell_NotifyIconW(NIM_DELETE, &data);
}

fn set_tip(data: &mut NOTIFYICONDATAW, text: &str) {
    for (target, source) in data.szTip.iter_mut().zip(text.encode_utf16()) {
        *target = source;
    }
    if let Some(last) = data.szTip.last_mut() {
        *last = 0;
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_group_loads_from_resources() {
        unsafe {
            let instance = GetModuleHandleW(ptr::null());
            assert!(!instance.is_null(), "module handle");
            let (icon, owned) = load_app_icon(instance);
            assert!(!icon.is_null(), "icon resource failed to load");
            assert!(owned, "expected the embedded icon, got the system fallback");
            DestroyIcon(icon);
        }
    }

    #[test]
    fn embedded_theme_tray_icons_load_from_resources() {
        unsafe {
            let instance = GetModuleHandleW(ptr::null());
            assert!(!instance.is_null(), "module handle");
            for group in [TRAY_DARK_ICON_GROUP, TRAY_LIGHT_ICON_GROUP] {
                let icon = load_icon_group(instance, group);
                assert!(
                    icon.is_some(),
                    "tray icon resource group {group} failed to load"
                );
                DestroyIcon(icon.unwrap());
            }
        }
    }
}
