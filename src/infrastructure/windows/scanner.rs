use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::metadata::LibraryStore;
use super::thumbnails::thumb_path;

const STATIC_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tiff", "tif"];
const IGNORED_DIRS: &[&str] = &[".git", "$RECYCLE.BIN", "System Volume Information", "node_modules"];

#[derive(Debug, Clone)]
pub(super) struct PendingThumb {
    pub key: String,
    pub source: PathBuf,
    pub dest: PathBuf,
    pub mtime: i64,
    pub filesize: i64,
}

pub(super) struct ScanOutput {
    pub roots: Vec<PathBuf>,
    pub items: Vec<wall_proto::WallpaperItem>,
    pub pending_thumbs: Vec<PendingThumb>,
}

pub(super) fn read_config_json() -> Value {
    let path = skwd_config::config_path();
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()))
}

pub(super) fn scan_library(config: &Value, cache_dir: &Path, store: &LibraryStore) -> ScanOutput {
    let roots = library_roots(config);
    let policy = skwd_config::LibraryPolicy::new(config);
    let multiple_roots = roots.len() > 1;
    let mut items = Vec::new();
    let mut pending_thumbs = Vec::new();
    let mut seen_keys = HashSet::new();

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
        collect_images(root, &policy, &mut files);
        files.sort();

        for file_path in files {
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
            let key = format!("static:{name}");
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

            let (width, height, hue, sat, richness, thumb, thumbnail_generated) =
                if let Some(entry) = cached {
                    (
                        entry.width,
                        entry.height,
                        entry.hue,
                        entry.sat,
                        entry.richness,
                        entry.thumb.clone(),
                        true,
                    )
                } else {
                    let (w, h) = image::image_dimensions(&file_path)
                        .map_or((0, 0), |(w, h)| (i64::from(w), i64::from(h)));
                    let thumb_ready = expected_thumb.is_file();
                    let thumb_str = if thumb_ready {
                        expected_thumb.to_string_lossy().into_owned()
                    } else {
                        let fallback_path = if w > 0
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
                        });
                        fallback_path
                    };
                    (w, h, 99, 0, 0, thumb_str, thumb_ready)
                };

            let tags = store.tags.get(&key).and_then(|list| {
                (!list.is_empty()).then(|| serde_json::to_string(list).unwrap_or_default())
            });
            let colors = serde_json::json!({ "hue": hue }).to_string();

            items.push(wall_proto::WallpaperItem {
                key: Some(key.clone()),
                name: Some(name),
                path: Some(file_path.to_string_lossy().into_owned()),
                kind: Some(wall_proto::kind::STATIC.to_string()),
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
                filesize: Some(filesize),
                mtime: Some(mtime),
                apply_count: store.apply_counts.get(&key).copied(),
                last_applied: store.last_applied.get(&key).copied(),
                ..wall_proto::WallpaperItem::default()
            });
        }
    }

    ScanOutput { roots, items, pending_thumbs }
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

fn collect_images(dir: &Path, policy: &skwd_config::LibraryPolicy, out: &mut Vec<PathBuf>) {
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
                collect_images(&path, policy, out);
            }
        } else if file_type.is_file() && is_static_image(&path) && !policy.excludes(&path) {
            out.push(path);
        }
    }
}

fn is_static_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| STATIC_EXTENSIONS.iter().any(|allowed| ext.eq_ignore_ascii_case(allowed)))
}

fn to_unix_path(path: &Path) -> String {
    path.components()
        .filter_map(|comp| comp.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}
