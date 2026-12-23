use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use image::{DynamicImage, RgbImage};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFSample, IMFSourceReader, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR,
    MF_VERSION, MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL,
    MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoArea, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, HSTRING, PROPVARIANT};

use super::super::thumbnails::{ImageAnalysis, finalize_thumbnail_and_analysis};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_FRAME_PROBES: usize = 8;
const DARK_FRAME_LUMA_THRESHOLD: u32 = 8;

#[derive(Debug, Clone, Copy)]
pub(in crate::infrastructure::windows) struct VideoThumbResult {
    pub analysis: ImageAnalysis,
    pub duration_ms: i64,
}

pub(in crate::infrastructure::windows) fn generate_video_thumbnail_and_analysis(
    source: &Path,
    dest: &Path,
) -> Result<VideoThumbResult, String> {
    match extract_via_media_foundation(source, dest) {
        Ok(res) => Ok(res),
        Err(mf_err) => {
            if let Ok(res) = extract_via_ffmpeg_fallback(source, dest) {
                return Ok(res);
            }
            Err(mf_err)
        }
    }
}

struct MfGuard {
    com_init: bool,
    mf_init: bool,
}

impl MfGuard {
    fn enter() -> Result<Self, String> {
        let com_init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let mf_init = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.is_ok();
        if !mf_init {
            if com_init {
                unsafe { CoUninitialize() };
            }
            return Err(String::from("MFStartup failed"));
        }
        Ok(Self { com_init, mf_init })
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        if self.mf_init {
            unsafe {
                let _ = MFShutdown();
            }
        }
        if self.com_init {
            unsafe { CoUninitialize() };
        }
    }
}

fn extract_via_media_foundation(source: &Path, dest: &Path) -> Result<VideoThumbResult, String> {
    let _guard = MfGuard::enter()?;
    let cleaned = strip_verbatim_prefix(source);

    let mut attrs: Option<IMFAttributes> = None;
    unsafe {
        MFCreateAttributes(&raw mut attrs, 1)
            .map_err(|err| format!("MFCreateAttributes: {err}"))?;
    }
    let attrs = attrs.ok_or_else(|| String::from("MFCreateAttributes returned null"))?;
    unsafe {
        attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(|err| format!("SetUINT32(ENABLE_VIDEO_PROCESSING): {err}"))?;
    }

    let url = HSTRING::from(cleaned.as_os_str());
    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&url, &attrs) }
        .map_err(|err| format!("MFCreateSourceReaderFromURL({}): {err}", cleaned.display()))?;

    let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let all_streams = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
    let media_source = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

    let duration_ms = unsafe { reader.GetPresentationAttribute(media_source, &MF_PD_DURATION) }
        .ok()
        .and_then(|pv| u64::try_from(&pv).ok())
        .map_or(0, |hns| (hns / 10_000) as i64);

    unsafe {
        let _ = reader.SetStreamSelection(all_streams, false);
        reader
            .SetStreamSelection(video_stream, true)
            .map_err(|err| format!("SetStreamSelection(video): {err}"))?;

        let out_type =
            MFCreateMediaType().map_err(|err| format!("MFCreateMediaType: {err}"))?;
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|err| format!("SetGUID(MFMediaType_Video): {err}"))?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|err| format!("SetGUID(MFVideoFormat_RGB32): {err}"))?;
        reader
            .SetCurrentMediaType(video_stream, None, &out_type)
            .map_err(|err| format!("SetCurrentMediaType(RGB32): {err}"))?;
    }

    // Seek slightly into the clip (10% up to 1s) to avoid opening black frames.
    if duration_ms > 500 {
        let seek_ms = (duration_ms / 10).clamp(200, 1000);
        let seek_hns = seek_ms.saturating_mul(10_000);
        let pos = PROPVARIANT::from(seek_hns);
        let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &raw const pos) };
    }

    let mut fallback_frame: Option<RgbImage> = None;
    for _ in 0..MAX_FRAME_PROBES {
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        unsafe {
            reader
                .ReadSample(video_stream, 0, None, Some(&raw mut flags), None, Some(&raw mut sample))
                .map_err(|err| format!("IMFSourceReader::ReadSample: {err}"))?;
        }
        if (flags & MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
            break;
        }
        if let Some(sample) = sample {
            let format = read_video_format(&reader, video_stream)?;
            if let Ok(rgb) = decode_sample_rgb32(&sample, format) {
                let bright = average_luma(&rgb) >= DARK_FRAME_LUMA_THRESHOLD;
                if bright {
                    let analysis =
                        finalize_thumbnail_and_analysis(&DynamicImage::ImageRgb8(rgb), dest)?;
                    return Ok(VideoThumbResult { analysis, duration_ms });
                }
                fallback_frame = Some(rgb);
            }
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            break;
        }
    }

    let rgb = fallback_frame
        .ok_or_else(|| format!("no video frames decoded from {}", cleaned.display()))?;
    let analysis = finalize_thumbnail_and_analysis(&DynamicImage::ImageRgb8(rgb), dest)?;
    Ok(VideoThumbResult { analysis, duration_ms })
}

#[derive(Clone, Copy)]
struct VideoFrameFormat {
    coded_width: u32,
    coded_height: u32,
    crop_x: u32,
    crop_y: u32,
    visible_width: u32,
    visible_height: u32,
    stride: i32,
}

fn read_video_format(reader: &IMFSourceReader, stream: u32) -> Result<VideoFrameFormat, String> {
    let media_type = unsafe { reader.GetCurrentMediaType(stream) }
        .map_err(|err| format!("GetCurrentMediaType: {err}"))?;
    let packed = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map_err(|err| format!("GetUINT64(MF_MT_FRAME_SIZE): {err}"))?;
    let coded_width = (packed >> 32) as u32;
    let coded_height = (packed & 0xFFFF_FFFF) as u32;
    if coded_width == 0 || coded_height == 0 {
        return Err(String::from("video frame size is zero"));
    }
    let stride = unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map_or((coded_width * 4) as i32, |raw| raw as i32);

    // Honor H.264/HEVC display aperture so 1080p isn't reported as 1088p macroblock-padded.
    let mut crop_x = 0u32;
    let mut crop_y = 0u32;
    let mut visible_width = coded_width;
    let mut visible_height = coded_height;
    for key in [&MF_MT_MINIMUM_DISPLAY_APERTURE, &MF_MT_GEOMETRIC_APERTURE] {
        let mut blob = [0u8; size_of::<MFVideoArea>()];
        let mut written = 0u32;
        if unsafe { media_type.GetBlob(key, &mut blob, Some(&raw mut written)) }.is_ok()
            && written as usize == size_of::<MFVideoArea>()
        {
            let area: MFVideoArea = unsafe { std::ptr::read_unaligned(blob.as_ptr().cast()) };
            let ox = u32::try_from(area.OffsetX.value).unwrap_or(0);
            let oy = u32::try_from(area.OffsetY.value).unwrap_or(0);
            let vw = u32::try_from(area.Area.cx).unwrap_or(0);
            let vh = u32::try_from(area.Area.cy).unwrap_or(0);
            if vw > 0
                && vh > 0
                && ox.saturating_add(vw) <= coded_width
                && oy.saturating_add(vh) <= coded_height
            {
                crop_x = ox;
                crop_y = oy;
                visible_width = vw;
                visible_height = vh;
                break;
            }
        }
    }

    Ok(VideoFrameFormat {
        coded_width,
        coded_height,
        crop_x,
        crop_y,
        visible_width,
        visible_height,
        stride,
    })
}

fn decode_sample_rgb32(sample: &IMFSample, fmt: VideoFrameFormat) -> Result<RgbImage, String> {
    let buffer: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|err| format!("ConvertToContiguousBuffer: {err}"))?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut cur_len = 0u32;
    unsafe {
        buffer
            .Lock(&raw mut ptr, None, Some(&raw mut cur_len))
            .map_err(|err| format!("IMFMediaBuffer::Lock: {err}"))?;
    }

    let result = (|| -> Result<RgbImage, String> {
        if ptr.is_null() || cur_len == 0 {
            return Err(String::from("empty video frame buffer"));
        }
        let abs_stride =
            usize::try_from(fmt.stride.unsigned_abs()).unwrap_or((fmt.coded_width * 4) as usize);
        let coded_row_bytes = (fmt.coded_width as usize) * 4;
        if abs_stride < coded_row_bytes {
            return Err(String::from("invalid video stride"));
        }
        let needed = abs_stride.saturating_mul(fmt.coded_height as usize);
        if (cur_len as usize) < needed {
            return Err(format!("short RGB32 buffer: got {cur_len}, need {needed}"));
        }
        let raw = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
        let bottom_up = fmt.stride < 0;
        let vis_w = fmt.visible_width as usize;
        let vis_h = fmt.visible_height as usize;
        let crop_x_bytes = (fmt.crop_x as usize) * 4;
        let crop_y = fmt.crop_y as usize;
        let mut rgb = vec![0u8; vis_w * vis_h * 3];
        for y in 0..vis_h {
            let logical_y = crop_y + y;
            let src_y = if bottom_up { fmt.coded_height as usize - 1 - logical_y } else { logical_y };
            let row_start = src_y * abs_stride + crop_x_bytes;
            let src_row = &raw[row_start..row_start + vis_w * 4];
            let dst_row = &mut rgb[y * vis_w * 3..(y + 1) * vis_w * 3];
            for (px_src, px_dst) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(3)) {
                // MFVideoFormat_RGB32 is BGRX in memory.
                px_dst[0] = px_src[2];
                px_dst[1] = px_src[1];
                px_dst[2] = px_src[0];
            }
        }
        RgbImage::from_raw(fmt.visible_width, fmt.visible_height, rgb)
            .ok_or_else(|| String::from("failed to build RgbImage from video frame"))
    })();

    unsafe {
        let _ = buffer.Unlock();
    }
    result
}

fn average_luma(img: &RgbImage) -> u32 {
    let raw = img.as_raw();
    if raw.len() < 3 {
        return 0;
    }
    let stride = ((raw.len() / 3) / 1024).max(1) * 3;
    let mut sum = 0u64;
    let mut count = 0u64;
    let mut idx = 0usize;
    while idx + 2 < raw.len() {
        let luma = (u64::from(raw[idx]) * 299
            + u64::from(raw[idx + 1]) * 587
            + u64::from(raw[idx + 2]) * 114)
            / 1000;
        sum += luma;
        count += 1;
        idx += stride;
    }
    if count == 0 { 0 } else { (sum / count) as u32 }
}

fn extract_via_ffmpeg_fallback(source: &Path, dest: &Path) -> Result<VideoThumbResult, String> {
    let cleaned = strip_verbatim_prefix(source);
    let tmp_png = dest.with_extension("ff.png");
    if let Some(parent) = tmp_png.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let status = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-ss", "00:00:00.500", "-i"])
        .arg(&cleaned)
        .args(["-frames:v", "1", "-f", "image2"])
        .arg(&tmp_png)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|err| format!("ffmpeg fallback unavailable: {err}"))?;

    if !status.success() || !tmp_png.is_file() {
        let _ = std::fs::remove_file(&tmp_png);
        return Err(String::from("ffmpeg fallback failed to extract frame"));
    }

    let decoded = image::ImageReader::open(&tmp_png)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|err| format!("open ffmpeg frame: {err}"))?
        .decode()
        .map_err(|err| format!("decode ffmpeg frame: {err}"))?;
    let _ = std::fs::remove_file(&tmp_png);

    let analysis = finalize_thumbnail_and_analysis(&decoded, dest)?;
    let duration_ms = probe_duration_ffprobe(&cleaned).unwrap_or(0);
    Ok(VideoThumbResult { analysis, duration_ms })
}

fn probe_duration_ffprobe(path: &Path) -> Option<i64> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let secs = text.trim().parse::<f64>().ok()?;
    (secs.is_finite() && secs > 0.0).then_some((secs * 1000.0).round() as i64)
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{stripped}"))
    } else if let Some(stripped) = text.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        canonical
    }
}

#[cfg(test)]
#[path = "thumb_tests.rs"]
mod tests;
