use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForSystem,
    MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CW_USEDEFAULT, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DispatchMessageW, FindWindowW, GetCursorPos,
    GetMessageW, GetSystemMetrics, HICON, HWND_TOPMOST, ICONINFO, IDI_APPLICATION, LoadIconW,
    MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PM_NOREMOVE,
    PeekMessageW, PostMessageW,
    RegisterClassW, RegisterWindowMessageW, SM_CXSCREEN, SM_CYSCREEN, SMTO_ABORTIFHUNG, SW_SHOW,
    SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, SendMessageTimeoutW,
    SetForegroundWindow, SetWindowPos, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND,
    WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::{HSTRING, PCWSTR};

const MUTEX_NAME: &str = "Local\\skwd-wall-v2.single-instance";
const CONTROL_CLASS: &str = "SkwdWallV2ControlWindow";
const DEFAULT_HOTKEY: &str = "ctrl+win+t";
const CONFIG_HOTKEY_PATH: &str = skwd_config::keys::windows::HOTKEY;
const TRAY_UID: u32 = 1;
const HOTKEY_ID: i32 = 1;
const WM_TRAY: u32 = WM_APP + 1;
const WM_SKWD_TOGGLE: u32 = WM_APP + 2;
const WM_SKWD_RELOAD_HOTKEY: u32 = WM_APP + 3;
const WM_SKWD_REFRESH_TRAY: u32 = WM_APP + 4;
const COPYDATA_COMMAND_TAG: usize = 0x534B_5744;
const MAX_COPYDATA_BYTES: usize = 4096;
const CMD_TOGGLE: usize = 1001;
const CMD_OPEN_CONFIG: usize = 1002;
const CMD_QUIT: usize = 1003;
const CMD_TOGGLE_AUTOSTART: usize = 1004;
const CMD_OPEN_LOGS: usize = 1005;

static TRAY_RESIDENT: AtomicBool = AtomicBool::new(false);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static TRAY_ICON_HANDLE: AtomicIsize = AtomicIsize::new(0);
static HOTKEY_REGISTERED: AtomicBool = AtomicBool::new(false);
static ACTIVE_MONITOR_NAME: Mutex<Option<String>> = Mutex::new(None);
static ACTIVE_HOTKEY_LABEL: Mutex<Option<String>> = Mutex::new(None);

pub struct SingleInstanceGuard {
    mutex: HANDLE,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.mutex.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.mutex);
            }
        }
    }
}

unsafe impl Send for SingleInstanceGuard {}

#[derive(Debug, Clone)]
pub(super) struct MonitorPlacement {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HotkeyConfig {
    Disabled,
    Bind { mods: u32, vk: u32, label: String },
}

pub fn tray_resident() -> bool {
    TRAY_RESIDENT.load(Ordering::Relaxed)
}

pub fn start_minimized() -> bool {
    should_run_resident()
        && std::env::args().any(|arg| arg == "--minimized" || arg == "--tray")
}

fn should_run_resident() -> bool {
    if std::env::var_os("SKWD_WALL_AUTO_EXIT_MS").is_some() {
        return false;
    }
    if std::env::var("SKWD_WALL_NO_TRAY").as_deref() == Ok("1") {
        return false;
    }
    !std::env::args().any(|arg| arg == "--no-tray")
}

pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    if std::env::var_os("SKWD_WALL_AUTO_EXIT_MS").is_some()
        || std::env::var("SKWD_WALL_NO_SINGLE_INSTANCE").as_deref() == Ok("1")
    {
        return None;
    }
    let name = HSTRING::from(MUTEX_NAME);
    let handle = unsafe { CreateMutexW(None, false, &name) }.ok()?;
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        let class = HSTRING::from(CONTROL_CLASS);
        if let Ok(existing) = unsafe { FindWindowW(&class, PCWSTR::null()) }
            && !existing.0.is_null()
        {
            let startup = crate::infrastructure::runtime::startup_panel();
            let profile = crate::infrastructure::runtime::startup_profile();
            if let Some(command) =
                super::shell::startup_control_command(startup.as_deref(), profile.as_deref())
            {
                send_control_command(existing, &command);
                log::info!(
                    "windows single-instance: forwarded startup command to running instance, exiting"
                );
            } else if start_minimized() {
                log::info!("windows single-instance: already running (minimized launch), exiting");
            } else {
                let _ = unsafe { PostMessageW(existing, WM_SKWD_TOGGLE, WPARAM(0), LPARAM(0)) };
                log::info!("windows single-instance: signaled running instance, exiting");
            }
            crate::hard_exit(0);
        }
    }
    Some(SingleInstanceGuard { mutex: handle })
}

pub fn activate_single_instance(guard: Option<SingleInstanceGuard>) {
    let resident = should_run_resident();
    if !resident && guard.is_none() {
        return;
    }
    TRAY_RESIDENT.store(resident, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("win-tray".into()).spawn(move || {
        run_control_window(resident);
        drop(guard);
    });
}

pub fn reload_hotkey() {
    let raw_hwnd = TRAY_HWND.load(Ordering::Acquire);
    if raw_hwnd != 0 {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let _ = unsafe { PostMessageW(hwnd, WM_SKWD_RELOAD_HOTKEY, WPARAM(0), LPARAM(0)) };
    }
}

pub fn refresh_tray() {
    let raw_hwnd = TRAY_HWND.load(Ordering::Acquire);
    if raw_hwnd != 0 {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let _ = unsafe { PostMessageW(hwnd, WM_SKWD_REFRESH_TRAY, WPARAM(0), LPARAM(0)) };
    }
}

pub fn cleanup_tray() {
    let raw_hwnd = TRAY_HWND.swap(0, Ordering::AcqRel);
    if raw_hwnd != 0 {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        unsafe {
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
            let _ = Shell_NotifyIconW(NIM_DELETE, &raw const nid);
        }
    }
    HOTKEY_REGISTERED.store(false, Ordering::Relaxed);
    let raw_icon = TRAY_ICON_HANDLE.swap(0, Ordering::AcqRel);
    if raw_icon != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(raw_icon as *mut core::ffi::c_void));
        }
    }
}

pub(super) fn cursor_monitor_placement() -> MonitorPlacement {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut cursor = POINT::default();
        if GetCursorPos(&raw mut cursor).is_ok() {
            let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, (&raw mut info.monitorInfo).cast()).as_bool() {
                let mut dpi_x = 96u32;
                let mut dpi_y = 96u32;
                let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y)
                    .is_ok()
                {
                    dpi_x.max(96)
                } else {
                    GetDpiForSystem().max(96)
                };
                let scale = dpi as f32 / 96.0;
                let rc = info.monitorInfo.rcMonitor;
                let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                let raw_name = String::from_utf16_lossy(&info.szDevice[..len]);
                let clean = raw_name.trim_start_matches(r"\\.\").to_string();
                let name = if clean.is_empty() { String::from("DISPLAY1") } else { clean };
                let placement = MonitorPlacement {
                    left: rc.left,
                    top: rc.top,
                    width: (rc.right - rc.left).max(640),
                    height: (rc.bottom - rc.top).max(480),
                    scale,
                    name,
                };
                *ACTIVE_MONITOR_NAME
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(placement.name.clone());
                return placement;
            }
        }
        let dpi = GetDpiForSystem().max(96);
        let scale = dpi as f32 / 96.0;
        let width = GetSystemMetrics(SM_CXSCREEN).max(1280);
        let height = GetSystemMetrics(SM_CYSCREEN).max(720);
        let placement = MonitorPlacement {
            left: 0,
            top: 0,
            width,
            height,
            scale,
            name: String::from("DISPLAY1"),
        };
        *ACTIVE_MONITOR_NAME.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(placement.name.clone());
        placement
    }
}

fn primary_monitor_scale() -> f32 {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let dpi =
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y).is_ok() {
                dpi_x.max(96)
            } else {
                GetDpiForSystem().max(96)
            };
        dpi as f32 / 96.0
    }
}

/// Computes initial `iced::window::Settings` logical position/size so that when `winit`
/// multiplies them by the primary monitor scale during window creation, the window lands
/// on the target monitor's exact physical rectangle even in mixed-DPI multi-monitor setups.
pub(super) fn initial_overlay_logical_rect() -> (f32, f32, f32, f32) {
    let mon = cursor_monitor_placement();
    let creation_scale = primary_monitor_scale();
    (
        mon.left as f32 / creation_scale,
        mon.top as f32 / creation_scale,
        mon.width as f32 / creation_scale,
        mon.height as f32 / creation_scale,
    )
}

/// Pins the Win32 `HWND` directly to the exact physical pixel rectangle of whichever monitor
/// currently holds the cursor, eliminating mixed-DPI logical-to-physical drift across monitors.
/// Returns the target monitor's logical `(width, height)`.
pub(super) fn apply_cursor_monitor_to_hwnd(raw_hwnd: isize) -> (f32, f32) {
    let mon = cursor_monitor_placement();
    let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
    unsafe {
        // Move while hidden first so the window never flashes on the previous monitor,
        // then show and pin exact physical pixels after WM_DPICHANGED settles.
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            mon.left,
            mon.top,
            mon.width,
            mon.height,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            mon.left,
            mon.top,
            mon.width,
            mon.height,
            SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
        let _ = SetForegroundWindow(hwnd);
    }
    let logical_w = mon.width as f32 / mon.scale;
    let logical_h = mon.height as f32 / mon.scale;
    log::info!(
        "windows overlay placed on {} phys=({}, {}) {}x{} scale={:.2} logical={:.1}x{:.1}",
        mon.name,
        mon.left,
        mon.top,
        mon.width,
        mon.height,
        mon.scale,
        logical_w,
        logical_h
    );
    (logical_w, logical_h)
}

#[cfg_attr(test, allow(dead_code))]
pub(super) fn active_monitor_name() -> Option<String> {
    let existing = ACTIVE_MONITOR_NAME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    existing.or_else(|| Some(cursor_monitor_placement().name))
}

fn send_wake(wake: crate::infrastructure::runtime::Wake) {
    for _ in 0..400 {
        if let Some(tx) = crate::app::wake_sender() {
            let _ = tx.unbounded_send(wake);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn configured_hotkey_raw() -> String {
    if let Ok(env_val) = std::env::var("SKWD_WALL_HOTKEY") {
        return env_val;
    }
    let config_raw = std::fs::read_to_string(skwd_config::config_path())
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    if let Some(root) = config_raw {
        let value = skwd_config::str_at(&root, CONFIG_HOTKEY_PATH, "");
        if !value.trim().is_empty() {
            return value;
        }
    }
    String::from(DEFAULT_HOTKEY)
}

pub(super) fn parse_hotkey_spec(raw: &str) -> HotkeyConfig {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("disabled")
    {
        return HotkeyConfig::Disabled;
    }

    let mut mods = MOD_NOREPEAT.0;
    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut has_win = false;
    let mut vk: Option<(u32, String)> = None;

    for token in trimmed.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                mods |= MOD_CONTROL.0;
                has_ctrl = true;
            }
            "alt" => {
                mods |= MOD_ALT.0;
                has_alt = true;
            }
            "shift" => {
                mods |= MOD_SHIFT.0;
                has_shift = true;
            }
            "win" | "super" | "meta" | "logo" => {
                mods |= MOD_WIN.0;
                has_win = true;
            }
            "space" => vk = Some((0x20, String::from("Space"))),
            "tab" => vk = Some((0x09, String::from("Tab"))),
            "~" | "`" | "grave" | "backquote" => vk = Some((0xC0, String::from("`"))),
            "-" | "minus" => vk = Some((0xBD, String::from("-"))),
            "=" | "equal" => vk = Some((0xBB, String::from("="))),
            "[" => vk = Some((0xDB, String::from("["))),
            "]" => vk = Some((0xDD, String::from("]"))),
            "\\" => vk = Some((0xDC, String::from("\\"))),
            ";" => vk = Some((0xBA, String::from(";"))),
            "'" => vk = Some((0xDE, String::from("'"))),
            "," => vk = Some((0xBC, String::from(","))),
            "." => vk = Some((0xBE, String::from("."))),
            "/" => vk = Some((0xBF, String::from("/"))),
            f_key if f_key.starts_with('f') && f_key.len() <= 3 => {
                if let Ok(n) = f_key[1..].parse::<u32>()
                    && (1..=12).contains(&n)
                {
                    vk = Some((0x6F + n, format!("F{n}")));
                }
            }
            key if key.len() == 1 => {
                let ch = key.as_bytes()[0].to_ascii_uppercase();
                if ch.is_ascii_alphanumeric() {
                    vk = Some((u32::from(ch), (ch as char).to_string()));
                }
            }
            _ => {}
        }
    }

    if let Some((code, key_label)) = vk
        && (has_ctrl || has_alt || has_shift || has_win)
    {
        let mut parts = Vec::new();
        if has_ctrl {
            parts.push("Ctrl");
        }
        if has_alt {
            parts.push("Alt");
        }
        if has_shift {
            parts.push("Shift");
        }
        if has_win {
            parts.push("Win");
        }
        parts.push(&key_label);
        HotkeyConfig::Bind { mods, vk: code, label: parts.join("+") }
    } else {
        HotkeyConfig::Bind {
            mods: (MOD_CONTROL | MOD_WIN | MOD_NOREPEAT).0,
            vk: u32::from(b'T'),
            label: String::from("Ctrl+Win+T"),
        }
    }
}

fn apply_hotkey_registration(hwnd: HWND) -> (Option<String>, bool) {
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
    }
    match parse_hotkey_spec(&configured_hotkey_raw()) {
        HotkeyConfig::Disabled => {
            HOTKEY_REGISTERED.store(false, Ordering::Relaxed);
            *ACTIVE_HOTKEY_LABEL.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            log::info!("windows global hotkey disabled");
            (None, false)
        }
        HotkeyConfig::Bind { mods, vk, label } => {
            let ok = unsafe { RegisterHotKey(hwnd, HOTKEY_ID, HOT_KEY_MODIFIERS(mods), vk) }.is_ok();
            HOTKEY_REGISTERED.store(ok, Ordering::Relaxed);
            *ACTIVE_HOTKEY_LABEL.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(label.clone());
            if ok {
                log::info!("windows global hotkey registered: {label}");
            } else {
                log::warn!(
                    "windows global hotkey {label} is already in use by another app; \
                     set `{CONFIG_HOTKEY_PATH}` in {} or `SKWD_WALL_HOTKEY` to customize",
                    skwd_config::config_path().display()
                );
            }
            (Some(label), ok)
        }
    }
}

fn tray_tooltip(label: Option<&str>, registered: bool) -> String {
    match (label, registered) {
        (Some(hotkey), true) => crate::i18n::tr_args!("tray-tooltip-hotkey", hotkey => hotkey),
        (Some(hotkey), false) => {
            crate::i18n::tr_args!("tray-tooltip-hotkey-in-use", hotkey => hotkey)
        }
        (None, _) => String::from("Skwd-wall"),
    }
}

fn run_control_window(resident: bool) {
    unsafe {
        let hmodule = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);
        let class_name = HSTRING::from(CONTROL_CLASS);

        let wc = WNDCLASSW {
            lpfnWndProc: Some(control_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&raw const wc);

        let taskbar_msg = RegisterWindowMessageW(&HSTRING::from("TaskbarCreated"));
        TASKBAR_CREATED_MSG.store(taskbar_msg, Ordering::Relaxed);

        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            &class_name,
            &HSTRING::from("Skwd-wall Control"),
            WINDOW_STYLE(0),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        ) else {
            log::warn!("windows control window creation failed");
            return;
        };

        TRAY_HWND.store(hwnd.0 as isize, Ordering::Release);

        if resident {
            let (label, registered) = apply_hotkey_registration(hwnd);
            let tip = tray_tooltip(label.as_deref(), registered);
            add_tray_icon(hwnd, &tip);
        }

        let mut msg = MSG::default();
        let _ = PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE);
        while GetMessageW(&raw mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
}

unsafe fn add_tray_icon(hwnd: HWND, tip: &str) {
    let icon = create_skwd_icon()
        .or_else(|| unsafe { LoadIconW(None, IDI_APPLICATION) }.ok())
        .unwrap_or_default();
    let old = TRAY_ICON_HANDLE.swap(icon.0 as isize, Ordering::AcqRel);
    if old != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(old as *mut core::ffi::c_void));
        }
    }
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &raw const nid) }.as_bool() {
        log::warn!("windows tray icon registration failed");
    }
}

unsafe fn update_tray_tooltip(hwnd: HWND, tip: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &raw const nid) };
}

fn create_skwd_icon() -> Option<HICON> {
    const SIZE: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let color_bmp =
        unsafe { CreateDIBSection(None, &raw const bmi, DIB_RGB_COLORS, &raw mut bits, None, 0) }
            .ok()?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(color_bmp);
        }
        return None;
    }
    let pixels =
        unsafe { core::slice::from_raw_parts_mut(bits.cast::<u8>(), (SIZE * SIZE * 4) as usize) };
    let center = (SIZE as f32 - 1.0) * 0.5;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = (x as f32 - center) / center;
            let dy = (y as f32 - center) / center;
            let diamond = dx.abs() + dy.abs();
            let idx = ((y * SIZE + x) * 4) as usize;
            if diamond <= 0.92 {
                let t = ((dx + dy + 2.0) * 0.25).clamp(0.0, 1.0);
                let inner = diamond < 0.48;
                let (r, g, b) = if inner {
                    (235u8, 245u8, 255u8)
                } else {
                    (
                        (88.0 + t * 90.0) as u8,
                        (165.0 - t * 35.0) as u8,
                        (255.0 - t * 20.0) as u8,
                    )
                };
                let edge = ((0.92 - diamond) * 14.0).clamp(0.0, 1.0);
                let a = (edge * 255.0) as u8;
                pixels[idx] = b;
                pixels[idx + 1] = g;
                pixels[idx + 2] = r;
                pixels[idx + 3] = a;
            } else {
                pixels[idx..idx + 4].fill(0);
            }
        }
    }
    let mask_bmp = unsafe { CreateBitmap(SIZE, SIZE, 1, 1, None) };
    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let icon = unsafe { CreateIconIndirect(&raw const info) }.ok();
    unsafe {
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
    }
    icon
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    let active_label = ACTIVE_HOTKEY_LABEL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let registered = HOTKEY_REGISTERED.load(Ordering::Relaxed);
    let toggle_label = match (active_label.as_deref(), registered) {
        (Some(hotkey), true) => crate::i18n::tr_args!("tray-toggle-hotkey", hotkey => hotkey),
        _ => crate::i18n::tr("tray-toggle").to_string(),
    };
    let toggle_text = HSTRING::from(toggle_label);
    let autostart_enabled = super::windows_autostart::is_autostart_enabled();
    let autostart_flags = MF_STRING | if autostart_enabled { MF_CHECKED } else { MF_UNCHECKED };
    let autostart_text = HSTRING::from(crate::i18n::tr("tray-autostart"));
    let config_text = HSTRING::from(crate::i18n::tr("tray-open-config"));
    let logs_text = HSTRING::from(crate::i18n::tr("tray-open-logs"));
    let quit_text = HSTRING::from(crate::i18n::tr("tray-quit"));
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE, &toggle_text);
        if let Some(hotkey) = active_label.as_deref()
            && !registered
        {
            let conflict_text =
                HSTRING::from(crate::i18n::tr_args!("tray-hotkey-conflict", hotkey => hotkey));
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED | MF_DISABLED, 0, &conflict_text);
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, autostart_flags, CMD_TOGGLE_AUTOSTART, &autostart_text);
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CONFIG, &config_text);
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_LOGS, &logs_text);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, &quit_text);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&raw mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, None);
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

fn open_config_file() {
    let path = skwd_config::config_path();
    if !path.is_file() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let default_json =
            format!("{{\n  \"windows\": {{\n    \"hotkey\": \"{DEFAULT_HOTKEY}\"\n  }}\n}}\n");
        let _ = std::fs::write(&path, default_json);
    }
    let verb = HSTRING::from("open");
    let target = HSTRING::from(path.as_os_str());
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn open_log_file() {
    let target_path = skwd_log::log_path("skwd-wall").filter(|p| p.is_file()).or_else(|| {
        skwd_log::log_path("skwd-wall").and_then(|p| p.parent().map(std::path::Path::to_path_buf))
    });
    let Some(path) = target_path else {
        return;
    };
    let verb = HSTRING::from("open");
    let target = HSTRING::from(path.as_os_str());
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

unsafe extern "system" fn control_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if taskbar_msg != 0 && msg == taskbar_msg && tray_resident() {
        let label = ACTIVE_HOTKEY_LABEL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let tip = tray_tooltip(label.as_deref(), HOTKEY_REGISTERED.load(Ordering::Relaxed));
        unsafe { add_tray_icon(hwnd, &tip) };
        return LRESULT(0);
    }
    match msg {
        WM_HOTKEY if wparam.0 == HOTKEY_ID as usize => {
            log::info!("windows hotkey pressed: toggling picker");
            send_wake(crate::infrastructure::runtime::Wake::Toggle);
            LRESULT(0)
        }
        WM_SKWD_TOGGLE => {
            log::info!("windows single-instance wake: toggling picker");
            send_wake(crate::infrastructure::runtime::Wake::Toggle);
            LRESULT(0)
        }
        WM_COPYDATA => {
            if let Some(raw) = decode_copydata_command(lparam) {
                let wake = super::shell::parse_control_command(&raw);
                log::info!("windows single-instance command: {wake:?}");
                send_wake(wake);
                LRESULT(1)
            } else {
                LRESULT(0)
            }
        }
        WM_SKWD_RELOAD_HOTKEY => {
            if tray_resident() {
                let (label, registered) = apply_hotkey_registration(hwnd);
                let tip = tray_tooltip(label.as_deref(), registered);
                unsafe { update_tray_tooltip(hwnd, &tip) };
            }
            LRESULT(0)
        }
        WM_SKWD_REFRESH_TRAY => {
            if tray_resident() {
                let label = ACTIVE_HOTKEY_LABEL
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let tip = tray_tooltip(label.as_deref(), HOTKEY_REGISTERED.load(Ordering::Relaxed));
                unsafe { update_tray_tooltip(hwnd, &tip) };
            }
            LRESULT(0)
        }
        WM_TRAY => {
            let event = (lparam.0 & 0xffff) as u32;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    send_wake(crate::infrastructure::runtime::Wake::Toggle);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    unsafe { show_tray_menu(hwnd) };
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xffff;
            match cmd {
                CMD_TOGGLE => send_wake(crate::infrastructure::runtime::Wake::Toggle),
                CMD_TOGGLE_AUTOSTART => {
                    let next = !super::windows_autostart::is_autostart_enabled();
                    if let Err(err) = super::windows_autostart::set_autostart_enabled(next) {
                        log::warn!("windows autostart toggle failed: {err}");
                    }
                }
                CMD_OPEN_CONFIG => open_config_file(),
                CMD_OPEN_LOGS => open_log_file(),
                CMD_QUIT => {
                    log::info!("windows tray quit requested");
                    crate::hard_exit(0);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            cleanup_tray();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
#[path = "windows_tray_tests.rs"]
mod tests;

fn send_control_command(target: HWND, command: &str) {
    let bytes = command.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_COPYDATA_BYTES {
        return;
    }
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_COMMAND_TAG,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr().cast_mut().cast(),
    };
    let mut ignored = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            target,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM((&raw const cds) as isize),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&raw mut ignored),
        );
    }
}

fn decode_copydata_command(lparam: LPARAM) -> Option<String> {
    if lparam.0 == 0 {
        return None;
    }
    let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
    if cds.dwData != COPYDATA_COMMAND_TAG || cds.lpData.is_null() {
        return None;
    }
    let len = cds.cbData as usize;
    if len == 0 || len > MAX_COPYDATA_BYTES {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(cds.lpData.cast::<u8>(), len) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}
