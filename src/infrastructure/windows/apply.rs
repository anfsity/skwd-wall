use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{BOOL, COLORREF, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::Shell::{
    DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_SPAN, DWPOS_STRETCH,
    DWPOS_TILE, DesktopWallpaper, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
    FOF_SILENT, IDesktopWallpaper, SHFILEOPSTRUCTW, SHFileOperationW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE,
    SPIF_UPDATEINIFILE, SystemParametersInfoW,
};
use windows::core::{HSTRING, PCWSTR};

use super::thumbnails::stable_hash;

const NATIVE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "bmp", "dib"];

#[derive(Debug, Clone)]
pub(super) struct MonitorDesc {
    pub name: String,
    pub label: String,
    pub width: i32,
    pub height: i32,
}

pub(super) fn enumerate_monitors() -> Vec<MonitorDesc> {
    unsafe extern "system" fn callback(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<MonitorDesc>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmon, (&raw mut info.monitorInfo).cast()) }.as_bool() {
            let rc = info.monitorInfo.rcMonitor;
            let width = (rc.right - rc.left).max(1);
            let height = (rc.bottom - rc.top).max(1);
            let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let raw_name = String::from_utf16_lossy(&info.szDevice[..len]);
            let clean = raw_name.trim_start_matches(r"\\.\").to_string();
            let name = if clean.is_empty() {
                format!("DISPLAY{}", list.len() + 1)
            } else {
                clean
            };
            let primary = (info.monitorInfo.dwFlags & 1) != 0;
            let label = if primary {
                format!("{name} (Primary)")
            } else {
                name.clone()
            };
            list.push(MonitorDesc { name, label, width, height });
        }
        BOOL(1)
    }

    let mut monitors: Vec<MonitorDesc> = Vec::new();
    let _ = unsafe {
        EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(callback),
            LPARAM((&raw mut monitors) as isize),
        )
    };
    if monitors.is_empty() {
        let (width, height) = primary_monitor_size();
        monitors.push(MonitorDesc {
            name: String::from("DISPLAY1"),
            label: String::from("Windows Desktop"),
            width,
            height,
        });
    }
    monitors
}

pub(super) fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    if !path.exists() {
        return Ok(());
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cleaned = strip_verbatim_prefix(&canonical);
    let mut double_null: Vec<u16> = cleaned.as_os_str().encode_wide().collect();
    double_null.push(0);
    double_null.push(0);

    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(double_null.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOF_SILENT.0) as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&raw mut op) };
    if code == 0 && !op.fAnyOperationsAborted.as_bool() {
        Ok(())
    } else {
        Err(format!("SHFileOperationW delete failed (code {code})"))
    }
}

pub(super) fn primary_monitor_size() -> (i32, i32) {
    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    (width.max(1920), height.max(1080))
}

pub(super) fn apply_static_wallpaper(
    source: &Path,
    fill_mode: &str,
    fill_color: &str,
    cache_dir: &Path,
) -> Result<PathBuf, String> {
    if !source.is_file() {
        return Err(format!("wallpaper file not found: {}", source.display()));
    }
    let resolved = prepare_wallpaper_image(source, cache_dir)?;
    let position = map_fill_mode(fill_mode);
    let bg_color = parse_colorref(fill_color);
    match apply_via_desktop_wallpaper(&resolved, position, bg_color) {
        Ok(()) => Ok(resolved),
        Err(com_err) => {
            log::warn!("IDesktopWallpaper failed ({com_err}), falling back to SystemParametersInfoW");
            apply_via_spi(&resolved)?;
            Ok(resolved)
        }
    }
}

pub(super) fn current_desktop_wallpaper() -> Option<(PathBuf, String)> {
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Option<(PathBuf, String)> {
            let wallpaper: IDesktopWallpaper =
                CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).ok()?;
            let raw_path = wallpaper.GetWallpaper(PCWSTR::null()).ok()?;
            let path_str = raw_path.to_string().ok();
            CoTaskMemFree(Some(raw_path.0.cast()));
            let path = PathBuf::from(path_str?.trim());
            if !path.is_file() {
                return None;
            }
            let fill = wallpaper
                .GetPosition()
                .map_or_else(|_| String::from("fill"), |pos| fill_mode_name(pos).to_string());
            Some((path, fill))
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

fn prepare_wallpaper_image(source: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    let cleaned = strip_verbatim_prefix(&canonical);
    let ext = cleaned.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if ext.as_deref().is_some_and(|e| NATIVE_EXTENSIONS.contains(&e)) {
        return Ok(cleaned);
    }

    let meta = std::fs::metadata(&cleaned).map_err(|err| format!("read metadata: {err}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let key = format!("{}|{}|{mtime}", cleaned.display(), meta.len());
    let out_dir = cache_dir.join("windows-applied");
    let _ = std::fs::create_dir_all(&out_dir);
    let out_path = out_dir.join(format!("{:016x}.png", stable_hash(key.as_bytes())));
    if out_path.is_file() {
        return Ok(strip_verbatim_prefix(&out_path));
    }

    let decoded = image::ImageReader::open(&cleaned)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|err| format!("open image {}: {err}", cleaned.display()))?
        .decode()
        .map_err(|err| format!("decode image {}: {err}", cleaned.display()))?;
    let tmp_path = out_dir.join(format!("{:016x}.tmp.png", stable_hash(key.as_bytes())));
    decoded
        .save_with_format(&tmp_path, image::ImageFormat::Png)
        .map_err(|err| format!("convert wallpaper to png: {err}"))?;
    let _ = std::fs::remove_file(&out_path);
    std::fs::rename(&tmp_path, &out_path)
        .map_err(|err| format!("finalize converted wallpaper: {err}"))?;
    Ok(strip_verbatim_prefix(&out_path))
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{stripped}"))
    } else if let Some(stripped) = text.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

fn map_fill_mode(mode: &str) -> DESKTOP_WALLPAPER_POSITION {
    match mode.trim().to_ascii_lowercase().as_str() {
        "fit" | "contain" => DWPOS_FIT,
        "stretch" => DWPOS_STRETCH,
        "tile" => DWPOS_TILE,
        "center" | "centre" | "no" => DWPOS_CENTER,
        "span" => DWPOS_SPAN,
        _ => DWPOS_FILL,
    }
}

fn fill_mode_name(pos: DESKTOP_WALLPAPER_POSITION) -> &'static str {
    match pos {
        DWPOS_FIT => "fit",
        DWPOS_STRETCH => "stretch",
        DWPOS_TILE => "tile",
        DWPOS_CENTER => "center",
        DWPOS_SPAN => "span",
        _ => "fill",
    }
}

pub(super) fn parse_colorref(hex: &str) -> Option<COLORREF> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some(COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)))
}

fn apply_via_desktop_wallpaper(
    path: &Path,
    position: DESKTOP_WALLPAPER_POSITION,
    bg_color: Option<COLORREF>,
) -> Result<(), String> {
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<(), String> {
            let wallpaper: IDesktopWallpaper =
                CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                    .map_err(|err| format!("CoCreateInstance(DesktopWallpaper): {err}"))?;
            if let Some(color) = bg_color
                && let Err(err) = wallpaper.SetBackgroundColor(color)
            {
                log::warn!("IDesktopWallpaper::SetBackgroundColor failed: {err}");
            }
            wallpaper
                .SetPosition(position)
                .map_err(|err| format!("SetPosition failed: {err}"))?;
            let path_h = HSTRING::from(path.as_os_str());
            wallpaper
                .SetWallpaper(PCWSTR::null(), &path_h)
                .map_err(|err| format!("SetWallpaper failed: {err}"))?;
            Ok(())
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

fn apply_via_spi(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_mut_ptr().cast()),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .map_err(|err| format!("SystemParametersInfoW(SPI_SETDESKWALLPAPER): {err}"))
    }
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;
