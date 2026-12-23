use std::path::{Path, PathBuf};

use image::imageops::FilterType;

use crate::contracts::preview::{PREVIEW_HEIGHT, PREVIEW_WIDTH};

const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
const SAMPLE_W: u32 = 64;
const SAMPLE_H: u32 = 36;
const GRAY_BUCKET: i64 = 99;

#[derive(Debug, Clone, Copy)]
pub(super) struct ImageAnalysis {
    pub width: i64,
    pub height: i64,
    pub hue: i64,
    pub sat: i64,
    pub richness: i64,
}

pub(super) fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub(super) fn thumb_path(cache_dir: &Path, key: &str, mtime: i64, filesize: i64) -> PathBuf {
    let id = format!("{key}|{mtime}|{filesize}");
    cache_dir.join("thumbs").join(format!("{:016x}.jpg", stable_hash(id.as_bytes())))
}

pub(super) fn generate_thumbnail_and_analysis(
    source: &Path,
    dest: &Path,
) -> Result<ImageAnalysis, String> {
    let mut reader = image::ImageReader::open(source)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|err| format!("open {}: {err}", source.display()))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    reader.limits(limits);

    let decoded = reader.decode().map_err(|err| format!("decode {}: {err}", source.display()))?;
    finalize_thumbnail_and_analysis(&decoded, dest)
}

pub(super) fn finalize_thumbnail_and_analysis(
    decoded: &image::DynamicImage,
    dest: &Path,
) -> Result<ImageAnalysis, String> {
    let width = i64::from(decoded.width());
    let height = i64::from(decoded.height());

    let sample = decoded.resize_exact(SAMPLE_W, SAMPLE_H, FilterType::Triangle).to_rgb8();
    let (hue, sat, richness) = analyze_colors(sample.as_raw());

    let thumb = decoded.resize_to_fill(PREVIEW_WIDTH, PREVIEW_HEIGHT, FilterType::Triangle).to_rgb8();
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = dest.with_extension("tmp.jpg");
    let mut file =
        std::fs::File::create(&tmp).map_err(|err| format!("create thumb {}: {err}", tmp.display()))?;
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 86);
    encoder
        .encode_image(&thumb)
        .map_err(|err| format!("encode thumb {}: {err}", dest.display()))?;
    drop(file);
    let _ = std::fs::remove_file(dest);
    std::fs::rename(&tmp, dest).map_err(|err| format!("rename thumb {}: {err}", dest.display()))?;

    Ok(ImageAnalysis { width, height, hue, sat, richness })
}

fn analyze_colors(rgb: &[u8]) -> (i64, i64, i64) {
    let mut hue_weights = [0.0f64; 12];
    let mut bucket_sat_sum = [0.0f64; 12];
    let mut bucket_count = [0u32; 12];
    let mut colorful_pixels = 0u32;
    let mut total_pixels = 0u32;
    let mut sat_sum = 0.0f64;

    for px in rgb.chunks_exact(3) {
        total_pixels += 1;
        let r = f64::from(px[0]) / 255.0;
        let g = f64::from(px[1]) / 255.0;
        let b = f64::from(px[2]) / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let lightness = (max + min) * 0.5;
        let sat = if delta < 1e-6 {
            0.0
        } else {
            delta / (1.0 - (2.0 * lightness - 1.0).abs()).max(1e-6)
        };
        sat_sum += sat;

        if sat >= 0.16 && (0.08..=0.94).contains(&lightness) {
            colorful_pixels += 1;
            let raw_hue = if (max - r).abs() < 1e-6 {
                ((g - b) / delta).rem_euclid(6.0)
            } else if (max - g).abs() < 1e-6 {
                (b - r) / delta + 2.0
            } else {
                (r - g) / delta + 4.0
            };
            let deg = (raw_hue * 60.0).rem_euclid(360.0);
            let bucket = (((deg + 15.0) % 360.0) / 30.0) as usize % 12;
            let weight = sat * (1.0 - (lightness - 0.5).abs());
            hue_weights[bucket] += weight;
            bucket_sat_sum[bucket] += sat;
            bucket_count[bucket] += 1;
        }
    }

    if total_pixels == 0 {
        return (GRAY_BUCKET, 0, 0);
    }

    let colorful_ratio = f64::from(colorful_pixels) / f64::from(total_pixels);
    let avg_sat = ((sat_sum / f64::from(total_pixels)) * 100.0).round().clamp(0.0, 100.0) as i64;
    let active_buckets = hue_weights.iter().filter(|&&w| w > 1.5).count() as i64;
    let richness = ((active_buckets * 100) / 12).clamp(0, 100);

    if colorful_ratio < 0.08 {
        return (GRAY_BUCKET, avg_sat, richness);
    }

    let (best_bucket, _) = hue_weights
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap_or((0, &0.0));
    let dominant_sat = if bucket_count[best_bucket] > 0 {
        ((bucket_sat_sum[best_bucket] / f64::from(bucket_count[best_bucket])) * 100.0)
            .round()
            .clamp(0.0, 100.0) as i64
    } else {
        avg_sat
    };
    (best_bucket as i64, dominant_sat, richness)
}
