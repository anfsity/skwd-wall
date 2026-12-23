use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::metadata::LibraryStore;
use super::thumbnails::thumb_path;

const STATIC_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tiff", "tif"];
const IGNORED_DIRS: &[&str] = &[".git", "$RECYCLE.BIN", "System Volume Information", "node_modules"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MediaFileKind {
    Static,
    Video,
}

#[derive(Debug, Clone)]
pub(super) struct PendingThumb {
    pub key: String,
    pub source: PathBuf,
    pub dest: PathBuf,
    pub mtime: i64,
    pub filesize: i64,
    pub is_video: bool,
}

pub(super) struct ScanOutput {
    pub roots: Vec<PathBuf>,
    pub items: Vec<wall_proto::WallpaperItem>,
    pub pending_thumbs: Vec<PendingThumb>,
    pub static_count: usize,
    pub video_count: usize,
}

pub(super) fn read_config_json() -> Value {
    let path = skwd_config::config_path();
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()))
}

pub(super) fn classify_media_file(path: &Path) -> Option<MediaFileKind> {
    let ext = path.extension()?.to_str()?;
    if paper_control::VIDEO_EXTS.iter().any(|allowed| ext.eq_ignore_ascii_case(allowed)) {
        return Some(MediaFileKind::Video);
    }
    if STATIC_EXTENSIONS.iter().any(|allowed| ext.eq_ignore_ascii_case(allowed)) {
        return Some(MediaFileKind::Static);
    }
    None
}

pub(super) fn scan_library(config: &Value, cache_dir: &Path, store: &LibraryStore) -> ScanOutput {
    let roots = library_roots(config);
    let policy = skwd_config::LibraryPolicy::new(config);
    let multiple_roots = roots.len() > 1;
    let mut items = Vec::new();
    let mut pending_thumbs = Vec::new();
    let mut seen_keys = HashSet::new();
    let mut static_count = 0usize;
    let mut video_count = 0usize;

    for (root_idx, root) in roots.iter().enumerate() {
        if !root.is_dir() {
            continue;
        }
        let root_label = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("folder-{root_idx}"));

        let mut files = Vec::new();
        collect_media_files(root, &policy, &mut files);
        files.sort_by(|a, b| a.0.cmp(&b.0));

        for (file_path, media_kind) in files {
            let Ok(relative) = file_path.strip_prefix(root) else {
                continue;
            };
            let rel_unix = to_unix_path(relative);
            if rel_unix.is_empty() {
                continue;
            }
            let name = if multiple_roots && root_idx > 0 {
                format!("{root_label}/{rel_unix}")
            } else {
                rel_unix
            };
            let is_video = media_kind == MediaFileKind::Video;
            let key_prefix = if is_video { wall_proto::kind::VIDEO } else { wall_proto::kind::STATIC };
            let key = format!("{key_prefix}:{name}");
            if !seen_keys.insert(key.clone()) {
                continue;
            }

            let Ok(meta) = std::fs::metadata(&file_path) else {
                continue;
            };
            let filesize = meta.len() as i64;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);

            let expected_thumb = thumb_path(cache_dir, &key, mtime, filesize);
            let cached = store.analysis.get(&key).filter(|entry| {
                entry.mtime == mtime
                    && entry.filesize == filesize
                    && !entry.thumb.is_empty()
                    && Path::new(&entry.thumb).is_file()
            });

            let (width, height, duration_ms, hue, sat, richness, thumb, thumbnail_generated) =
                if let Some(entry) = cached {
                    (
                        entry.width,
                        entry.height,
                        entry.duration_ms,
                        entry.hue,
                        entry.sat,
                        entry.richness,
                        entry.thumb.clone(),
                        true,
                    )
                } else {
                    let (w, h) = if is_video {
                        (0, 0)
                    } else {
                        image::image_dimensions(&file_path)
                            .map_or((0, 0), |(w, h)| (i64::from(w), i64::from(h)))
                    };
                    let thumb_ready = expected_thumb.is_file();
                    let thumb_str = if thumb_ready {
                        expected_thumb.to_string_lossy().into_owned()
                    } else {
                        let fallback_path = if !is_video
                            && w > 0
                            && h > 0
                            && w <= 4096
                            && h <= 4096
                            && w.saturating_mul(h) <= 8 * 1024 * 1024
                        {
                            file_path.to_string_lossy().into_owned()
                        } else {
                            expected_thumb.to_string_lossy().into_owned()
                        };
                        pending_thumbs.push(PendingThumb {
                            key: key.clone(),
                            source: file_path.clone(),
                            dest: expected_thumb,
                            mtime,
                            filesize,
                            is_video,
                        });
                        fallback_path
                    };
                    (w, h, 0, 99, 0, 0, thumb_str, thumb_ready)
                };

            let tags = store.tags.get(&key).and_then(|list| {
                (!list.is_empty()).then(|| serde_json::to_string(list).unwrap_or_default())
            });
            let colors = serde_json::json!({ "hue": hue }).to_string();
            let full_path = file_path.to_string_lossy().into_owned();

            if is_video {
                video_count += 1;
            } else {
                static_count += 1;
            }

            items.push(wall_proto::WallpaperItem {
                key: Some(key.clone()),
                name: Some(name),
                path: Some(full_path.clone()),
                video_file: is_video.then_some(full_path),
                kind: Some(key_prefix.to_string()),
                thumb: Some(thumb),
                thumbnail_generated,
                favourite: Some(i64::from(store.favourites.contains(&key))),
                hidden: store.hidden.contains(&key),
                hue: Some(hue),
                sat: Some(sat),
                richness: Some(richness),
                tags,
                colors: Some(colors),
                width: Some(width),
                height: Some(height),
                duration_ms: is_video.then_some(duration_ms),
                filesize: Some(filesize),
                mtime: Some(mtime),
                apply_count: store.apply_counts.get(&key).copied(),
                last_applied: store.last_applied.get(&key).copied(),
                ..wall_proto::WallpaperItem::default()
            });
        }
    }

    ScanOutput { roots, items, pending_thumbs, static_count, video_count }
}

fn library_roots(config: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = skwd_config::library_folders(config)
        .into_iter()
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    if roots.is_empty() {
        roots.push(PathBuf::from(skwd_config::wallpaper_dir(config)));
    }
    roots
}

fn collect_media_files(
    dir: &Path,
    policy: &skwd_config::LibraryPolicy,
    out: &mut Vec<(PathBuf, MediaFileKind)>,
) {
    if policy.excludes(dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            let skip = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with('.') || IGNORED_DIRS.contains(&name));
            if !skip && !policy.excludes(&path) {
                collect_media_files(&path, policy, out);
            }
        } else if file_type.is_file()
            && !policy.excludes(&path)
            && let Some(kind) = classify_media_file(&path)
        {
            out.push((path, kind));
        }
    }
}

fn to_unix_path(path: &Path) -> String {
    path.components()
        .filter_map(|comp| comp.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
#[path = "scanner_tests.rs"]
mod tests;
