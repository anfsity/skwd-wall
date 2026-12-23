use std::collections::HashMap;
use std::path::{Path, PathBuf};

use image::{DynamicImage, GenericImageView, Rgb, RgbImage, imageops::FilterType};
use windows::Win32::Foundation::{BOOL, COLORREF, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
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
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StaticFillSpec {
    pub global_mode: String,
    pub fill_modes: HashMap<String, String>,
    pub global_color: String,
    pub background_colors: HashMap<String, String>,
}

impl StaticFillSpec {
    pub(super) fn effective_mode_for(&self, monitor_name: &str) -> String {
        let raw = self
            .fill_modes
            .get(monitor_name)
            .map(String::as_str)
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&self.global_mode);
        let normalized = raw.trim().to_ascii_lowercase();
        if normalized.is_empty() { String::from("fill") } else { normalized }
    }

    pub(super) fn effective_color_for(&self, monitor_name: &str) -> String {
        self.background_colors
            .get(monitor_name)
            .map(String::as_str)
            .filter(|c| !c.trim().is_empty())
            .unwrap_or(&self.global_color)
            .trim()
            .to_ascii_lowercase()
    }

    pub(super) fn needs_per_monitor_compositing(&self, monitors: &[MonitorDesc]) -> bool {
        let Some(first) = monitors.first() else {
            return false;
        };
        if monitors.len() <= 1 {
            return false;
        }
        let first_mode = self.effective_mode_for(&first.name);
        let first_color = self.effective_color_for(&first.name);
        monitors[1..].iter().any(|mon| {
            self.effective_mode_for(&mon.name) != first_mode
                || self.effective_color_for(&mon.name) != first_color
        })
    }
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
            list.push(MonitorDesc {
                name,
                label,
                left: rc.left,
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom,
                width,
                height,
            });
        }
        BOOL(1)
    }

    let prev_dpi = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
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
            left: 0,
            top: 0,
            right: width,
            bottom: height,
            width,
            height,
        });
    }
    if !prev_dpi.0.is_null() {
        unsafe {
            let _ = SetThreadDpiAwarenessContext(prev_dpi);
        }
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
    spec: &StaticFillSpec,
    cache_dir: &Path,
) -> Result<PathBuf, String> {
    if !source.is_file() {
        return Err(format!("wallpaper file not found: {}", source.display()));
    }
    let monitors = enumerate_monitors();
    if spec.needs_per_monitor_compositing(&monitors) {
        match apply_per_monitor_via_desktop_wallpaper(source, spec, &monitors, cache_dir) {
            Ok(()) => return Ok(source.to_path_buf()),
            Err(err) => {
                log::warn!(
                    "per-monitor IDesktopWallpaper apply failed ({err}), falling back to unified apply"
                );
            }
        }
    }

    let resolved = prepare_wallpaper_image(source, cache_dir)?;
    let unified_mode = monitors
        .first()
        .map_or_else(|| spec.global_mode.clone(), |mon| spec.effective_mode_for(&mon.name));
    let unified_color = monitors
        .first()
        .map_or_else(|| spec.global_color.clone(), |mon| spec.effective_color_for(&mon.name));
    let position = map_fill_mode(&unified_mode);
    let bg_color = parse_colorref(&unified_color);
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

pub(super) fn parse_rgb(hex: &str) -> Option<[u8; 3]> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some([r, g, b])
}

pub(super) fn parse_colorref(hex: &str) -> Option<COLORREF> {
    let [r, g, b] = parse_rgb(hex)?;
    Some(COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)))
}

fn apply_per_monitor_via_desktop_wallpaper(
    source: &Path,
    spec: &StaticFillSpec,
    monitors: &[MonitorDesc],
    cache_dir: &Path,
) -> Result<(), String> {
    let canonical = std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    let cleaned = strip_verbatim_prefix(&canonical);
    let meta = std::fs::metadata(&cleaned).map_err(|err| format!("read metadata: {err}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let filesize = meta.len();

    let com_targets = query_desktop_wallpaper_monitors()?;
    if com_targets.is_empty() {
        return Err(String::from("IDesktopWallpaper reported no active monitors"));
    }

    let mut decoded_cache: Option<DynamicImage> = None;
    let mut assignments: Vec<(String, PathBuf)> = Vec::with_capacity(com_targets.len());

    for (idx, (device_id, rect)) in com_targets.into_iter().enumerate() {
        let mon = match_monitor_desc(monitors, rect, idx);
        let width = (rect.right - rect.left).max(1) as u32;
        let height = (rect.bottom - rect.top).max(1) as u32;
        let mode = mon.map_or_else(|| spec.global_mode.clone(), |m| spec.effective_mode_for(&m.name));
        let color =
            mon.map_or_else(|| spec.global_color.clone(), |m| spec.effective_color_for(&m.name));
        let rendered = render_monitor_wallpaper(
            &cleaned,
            filesize,
            mtime,
            width,
            height,
            &mode,
            &color,
            cache_dir,
            &mut decoded_cache,
        )?;
        assignments.push((device_id, rendered));
    }

    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<(), String> {
            let wallpaper: IDesktopWallpaper =
                CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                    .map_err(|err| format!("CoCreateInstance(DesktopWallpaper): {err}"))?;
            if let Some(bg) = parse_colorref(&spec.global_color) {
                let _ = wallpaper.SetBackgroundColor(bg);
            }
            wallpaper
                .SetPosition(DWPOS_FILL)
                .map_err(|err| format!("SetPosition(DWPOS_FILL) failed: {err}"))?;
            for (device_id, path) in &assignments {
                let id_h = HSTRING::from(device_id.as_str());
                let path_h = HSTRING::from(path.as_os_str());
                wallpaper
                    .SetWallpaper(&id_h, &path_h)
                    .map_err(|err| format!("SetWallpaper({device_id}) failed: {err}"))?;
            }
            Ok(())
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

fn query_desktop_wallpaper_monitors() -> Result<Vec<(String, RECT)>, String> {
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<Vec<(String, RECT)>, String> {
            let wallpaper: IDesktopWallpaper =
                CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                    .map_err(|err| format!("CoCreateInstance(DesktopWallpaper): {err}"))?;
            let count = wallpaper
                .GetMonitorDevicePathCount()
                .map_err(|err| format!("GetMonitorDevicePathCount: {err}"))?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let Ok(raw_id) = wallpaper.GetMonitorDevicePathAt(i) else {
                    continue;
                };
                let id_str = raw_id.to_string().ok();
                let rect = wallpaper.GetMonitorRECT(PCWSTR(raw_id.0)).ok();
                CoTaskMemFree(Some(raw_id.0.cast()));
                if let (Some(id), Some(rc)) = (id_str, rect)
                    && !id.is_empty()
                    && rc.right > rc.left
                    && rc.bottom > rc.top
                {
                    out.push((id, rc));
                }
            }
            Ok(out)
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

fn match_monitor_desc(monitors: &[MonitorDesc], rect: RECT, fallback_idx: usize) -> Option<&MonitorDesc> {
    monitors
        .iter()
        .find(|m| {
            m.left == rect.left
                && m.top == rect.top
                && m.right == rect.right
                && m.bottom == rect.bottom
        })
        .or_else(|| {
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            monitors.iter().find(|m| m.width == w && m.height == h)
        })
        .or_else(|| monitors.get(fallback_idx))
}

#[allow(clippy::too_many_arguments)]
fn render_monitor_wallpaper(
    source: &Path,
    filesize: u64,
    mtime: u64,
    target_w: u32,
    target_h: u32,
    mode: &str,
    color_hex: &str,
    cache_dir: &Path,
    decoded_cache: &mut Option<DynamicImage>,
) -> Result<PathBuf, String> {
    let out_dir = cache_dir.join("windows-applied");
    let _ = std::fs::create_dir_all(&out_dir);
    let key = format!(
        "v1|{}|{filesize}|{mtime}|{target_w}x{target_h}|{mode}|{color_hex}",
        source.display()
    );
    let hash = stable_hash(key.as_bytes());
    let out_path = out_dir.join(format!("mon-{hash:016x}.png"));
    if out_path.is_file() {
        return Ok(strip_verbatim_prefix(&out_path));
    }

    if decoded_cache.is_none() {
        let mut reader = image::ImageReader::open(source)
            .and_then(image::ImageReader::with_guessed_format)
            .map_err(|err| format!("open image {}: {err}", source.display()))?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(256 * 1024 * 1024);
        reader.limits(limits);
        let img = reader
            .decode()
            .map_err(|err| format!("decode image {}: {err}", source.display()))?;
        *decoded_cache = Some(img);
    }
    let img = decoded_cache.as_ref().expect("decoded image initialized");
    let bg = parse_rgb(color_hex).unwrap_or([0, 0, 0]);
    let rendered = composite_for_monitor(img, target_w, target_h, mode, bg);

    let tmp_path = out_dir.join(format!("mon-{hash:016x}.tmp.png"));
    rendered
        .save_with_format(&tmp_path, image::ImageFormat::Png)
        .map_err(|err| format!("save monitor wallpaper png: {err}"))?;
    let _ = std::fs::remove_file(&out_path);
    std::fs::rename(&tmp_path, &out_path)
        .map_err(|err| format!("finalize monitor wallpaper png: {err}"))?;
    Ok(strip_verbatim_prefix(&out_path))
}

pub(super) fn composite_for_monitor(
    src: &DynamicImage,
    target_w: u32,
    target_h: u32,
    mode: &str,
    bg_rgb: [u8; 3],
) -> RgbImage {
    let target_w = target_w.max(1);
    let target_h = target_h.max(1);
    let (sw, sh) = src.dimensions();
    if sw == 0 || sh == 0 {
        return RgbImage::from_pixel(target_w, target_h, Rgb(bg_rgb));
    }

    match mode.trim().to_ascii_lowercase().as_str() {
        "fit" | "contain" => {
            let scale = (f64::from(target_w) / f64::from(sw))
                .min(f64::from(target_h) / f64::from(sh));
            let rw = ((f64::from(sw) * scale).round() as u32).clamp(1, target_w);
            let rh = ((f64::from(sh) * scale).round() as u32).clamp(1, target_h);
            let resized = src.resize_exact(rw, rh, FilterType::CatmullRom).to_rgb8();
            let mut canvas = RgbImage::from_pixel(target_w, target_h, Rgb(bg_rgb));
            let dx = i64::from((target_w - rw) / 2);
            let dy = i64::from((target_h - rh) / 2);
            image::imageops::replace(&mut canvas, &resized, dx, dy);
            canvas
        }
        "stretch" => src.resize_exact(target_w, target_h, FilterType::CatmullRom).to_rgb8(),
        "center" | "centre" | "no" => {
            let rgb = src.to_rgb8();
            let mut canvas = RgbImage::from_pixel(target_w, target_h, Rgb(bg_rgb));
            let copy_w = sw.min(target_w);
            let copy_h = sh.min(target_h);
            let src_x = (sw - copy_w) / 2;
            let src_y = (sh - copy_h) / 2;
            let dst_x = (target_w - copy_w) / 2;
            let dst_y = (target_h - copy_h) / 2;
            let view = image::imageops::crop_imm(&rgb, src_x, src_y, copy_w, copy_h).to_image();
            image::imageops::replace(&mut canvas, &view, i64::from(dst_x), i64::from(dst_y));
            canvas
        }
        "tile" => {
            let rgb = src.to_rgb8();
            let mut canvas = RgbImage::from_pixel(target_w, target_h, Rgb(bg_rgb));
            image::imageops::tile(&mut canvas, &rgb);
            canvas
        }
        // Default: "fill" / "cover" / "span" (per-monitor) — proportional scale + center crop.
        _ => src.resize_to_fill(target_w, target_h, FilterType::CatmullRom).to_rgb8(),
    }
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
