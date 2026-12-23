use std::sync::Once;

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HBRUSH, HDC, HMONITOR, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow, RDW_ALLCHILDREN,
    RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GWL_STYLE, GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
    SET_WINDOW_POS_FLAGS, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SMTO_NORMAL, SW_HIDE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SendMessageTimeoutW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, WM_ERASEBKGND, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::geometry::MonitorRect;

const VIDEO_HOST_CLASS: PCWSTR = w!("SkwdWallV2VideoHost");
const SPAWN_WORKERW_MSG: u32 = 0x052C;

static REGISTER_HOST_CLASS: Once = Once::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DesktopBounds {
    pub vx: i32,
    pub vy: i32,
    pub width: i32,
    pub height: i32,
    pub monitors: Vec<MonitorRect>,
}

#[derive(Debug, Clone, Copy)]
enum DesktopTarget {
    /// Windows 10 / Windows 11 <=23H2: top-level `WorkerW` behind `SHELLDLL_DefView`.
    WorkerW(HWND),
    /// Windows 11 24H2+ `RaisedDesktop`: child of `Progman` Z-ordered beneath `SHELLDLL_DefView`.
    ProgmanBehindDefView { progman: HWND, defview: HWND },
}

impl DesktopTarget {
    fn parent_hwnd(self) -> HWND {
        match self {
            Self::WorkerW(hwnd) => hwnd,
            Self::ProgmanBehindDefView { progman, .. } => progman,
        }
    }
}

pub(super) struct DesktopHostWindow {
    pub hwnd: HWND,
    target: DesktopTarget,
    pub bounds: DesktopBounds,
}

impl DesktopHostWindow {
    pub(super) fn create() -> Result<Self, String> {
        register_host_class();
        let target = resolve_desktop_target()?;
        let bounds = query_desktop_bounds();
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|err| format!("GetModuleHandleW: {err}"))?;

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                VIDEO_HOST_CLASS,
                w!("skwd-wall-video"),
                WS_POPUP,
                0,
                0,
                bounds.width,
                bounds.height,
                None,
                None,
                hinstance,
                None,
            )
        }
        .map_err(|err| format!("CreateWindowExW(video host): {err}"))?;

        let parent = target.parent_hwnd();
        unsafe {
            let _ = SetParent(hwnd, parent);
            let style = (GetWindowLongPtrW(hwnd, GWL_STYLE) & !(WS_POPUP.0 as isize))
                | (WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0) as isize;
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, style);
        }

        let host = Self { hwnd, target, bounds };
        host.apply_position();
        Ok(host)
    }

    pub(super) fn is_alive(&self) -> bool {
        let parent = self.target.parent_hwnd();
        unsafe { IsWindow(self.hwnd).as_bool() && IsWindow(parent).as_bool() }
    }

    pub(super) fn sync_bounds(&mut self) -> bool {
        let latest = query_desktop_bounds();
        if latest == self.bounds {
            return false;
        }
        self.bounds = latest;
        self.apply_position();
        true
    }

    pub(super) fn pump_messages(&self) {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&raw mut msg, self.hwnd, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
    }

    fn apply_position(&self) {
        let parent = self.target.parent_hwnd();
        let mut origin = POINT { x: self.bounds.vx, y: self.bounds.vy };
        let mapped = unsafe { ScreenToClient(parent, &raw mut origin) }.as_bool();
        if !mapped {
            origin = POINT { x: 0, y: 0 };
        }
        let (insert_after, extra_flags) = match self.target {
            DesktopTarget::WorkerW(_) => (HWND::default(), SWP_NOZORDER),
            DesktopTarget::ProgmanBehindDefView { defview, .. } => {
                (defview, SET_WINDOW_POS_FLAGS::default())
            }
        };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                insert_after,
                origin.x,
                origin.y,
                self.bounds.width,
                self.bounds.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED | extra_flags,
            );
        }
    }
}

impl Drop for DesktopHostWindow {
    fn drop(&mut self) {
        let parent = self.target.parent_hwnd();
        unsafe {
            if IsWindow(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = DestroyWindow(self.hwnd);
            }
            if IsWindow(parent).as_bool() {
                let _ = RedrawWindow(
                    parent,
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
                let _ = InvalidateRect(parent, None, true);
            }
            if let Ok(progman) = FindWindowW(w!("Progman"), None)
                && !progman.0.is_null()
                && progman != parent
            {
                let _ = InvalidateRect(progman, None, true);
            }
        }
    }
}

fn register_host_class() {
    REGISTER_HOST_CLASS.call_once(|| unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: VIDEO_HOST_CLASS,
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&raw const wc);
    });
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn resolve_desktop_target() -> Result<DesktopTarget, String> {
    let progman = unsafe { FindWindowW(w!("Progman"), None) }
        .map_err(|err| format!("FindWindowW(Progman): {err}"))?;
    if progman.0.is_null() {
        return Err(String::from("Progman window not found"));
    }

    // Ask Explorer to create/expose the background WorkerW behind desktop icons.
    let mut ignored = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            progman,
            SPAWN_WORKERW_MSG,
            WPARAM(0xD),
            LPARAM(1),
            SMTO_NORMAL,
            1000,
            Some(&raw mut ignored),
        );
    }

    if let Some(workerw) = find_background_workerw() {
        log::info!("windows video host target: WorkerW {:?}", workerw.0);
        return Ok(DesktopTarget::WorkerW(workerw));
    }

    // Retry with legacy (0, 0) parameters for older Windows 10 builds.
    unsafe {
        let _ = SendMessageTimeoutW(
            progman,
            SPAWN_WORKERW_MSG,
            WPARAM(0),
            LPARAM(0),
            SMTO_NORMAL,
            1000,
            Some(&raw mut ignored),
        );
    }

    if let Some(workerw) = find_background_workerw() {
        log::info!("windows video host target: WorkerW {:?} (retry)", workerw.0);
        return Ok(DesktopTarget::WorkerW(workerw));
    }

    // Windows 11 24H2+ RaisedDesktop: SHELLDLL_DefView remains a child of Progman.
    if let Ok(defview) = unsafe { FindWindowExW(progman, HWND::default(), w!("SHELLDLL_DefView"), None) }
        && !defview.0.is_null()
    {
        log::info!(
            "windows video host target: Progman {:?} behind SHELLDLL_DefView {:?}",
            progman.0,
            defview.0
        );
        return Ok(DesktopTarget::ProgmanBehindDefView { progman, defview });
    }

    Err(String::from("failed to locate Windows desktop WorkerW or Progman host"))
}

fn find_background_workerw() -> Option<HWND> {
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let found = unsafe { &mut *(lparam.0 as *mut Option<HWND>) };
        let has_defview = unsafe { FindWindowExW(hwnd, HWND::default(), w!("SHELLDLL_DefView"), None) }
            .is_ok_and(|dv| !dv.0.is_null());
        if has_defview
            && let Ok(workerw) = unsafe { FindWindowExW(HWND::default(), hwnd, w!("WorkerW"), None) }
            && !workerw.0.is_null()
        {
            *found = Some(workerw);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut found: Option<HWND> = None;
    let _ = unsafe { EnumWindows(Some(enum_cb), LPARAM((&raw mut found) as isize)) };
    found
}

pub(super) fn query_desktop_bounds() -> DesktopBounds {
    struct EnumCtx {
        vx: i32,
        vy: i32,
        monitors: Vec<MonitorRect>,
    }

    unsafe extern "system" fn mon_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut EnumCtx) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmon, (&raw mut info.monitorInfo).cast()) }.as_bool() {
            let rc = info.monitorInfo.rcMonitor;
            if rc.right > rc.left && rc.bottom > rc.top {
                let len =
                    info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                let raw_name = String::from_utf16_lossy(&info.szDevice[..len]);
                let clean = raw_name.trim_start_matches(r"\\.\").to_string();
                let name = if clean.is_empty() {
                    format!("DISPLAY{}", ctx.monitors.len() + 1)
                } else {
                    clean
                };
                ctx.monitors.push(MonitorRect {
                    name,
                    left: rc.left - ctx.vx,
                    top: rc.top - ctx.vy,
                    right: rc.right - ctx.vx,
                    bottom: rc.bottom - ctx.vy,
                });
            }
        }
        BOOL(1)
    }

    let prev_dpi = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let mut width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let mut height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if width <= 0 || height <= 0 {
        width = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1920);
        height = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1080);
    }

    let mut ctx = EnumCtx { vx, vy, monitors: Vec::new() };
    let _ = unsafe {
        EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(mon_cb),
            LPARAM((&raw mut ctx) as isize),
        )
    };
    if !prev_dpi.0.is_null() {
        unsafe {
            let _ = SetThreadDpiAwarenessContext(prev_dpi);
        }
    }
    if ctx.monitors.is_empty() {
        ctx.monitors.push(MonitorRect {
            name: String::from("DISPLAY1"),
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        });
    }

    DesktopBounds { vx, vy, width, height, monitors: ctx.monitors }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct WindowOcclusion {
    pub fullscreen: bool,
    pub maximized: bool,
}

const IGNORED_SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TaskListThumbnailWnd",
    "Shell_InputSwitchTopLevelWindow",
];

pub(super) fn detect_foreground_occlusion() -> WindowOcclusion {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return WindowOcclusion::default();
        }
        if fg == GetDesktopWindow() || fg == GetShellWindow() {
            return WindowOcclusion::default();
        }

        // Ignore our own process so skwd-wall's transparent overlay never pauses the wallpaper.
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(fg, Some(&raw mut pid));
        if pid == std::process::id() {
            return WindowOcclusion::default();
        }

        // Ignore cloaked UWP/shell windows (e.g. apps on another virtual desktop).
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return WindowOcclusion::default();
        }

        let mut class_buf = [0u16; 128];
        let len = GetClassNameW(fg, &mut class_buf) as usize;
        if len > 0 {
            let class_name = String::from_utf16_lossy(&class_buf[..len]);
            if IGNORED_SHELL_CLASSES.iter().any(|ignored| *ignored == class_name) {
                return WindowOcclusion::default();
            }
        }

        let maximized = IsZoomed(fg).as_bool();
        let mut win_rect = RECT::default();
        if GetWindowRect(fg, &raw mut win_rect).is_err() {
            return WindowOcclusion { fullscreen: false, maximized };
        }

        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mon_info =
            MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &raw mut mon_info).as_bool() {
            return WindowOcclusion { fullscreen: false, maximized };
        }
        let mon = mon_info.rcMonitor;
        let covers_monitor = win_rect.left <= mon.left
            && win_rect.top <= mon.top
            && win_rect.right >= mon.right
            && win_rect.bottom >= mon.bottom;
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
        let fullscreen = covers_monitor && (!has_caption || !maximized);

        WindowOcclusion { fullscreen, maximized }
    }
}
