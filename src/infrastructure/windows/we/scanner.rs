use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::super::metadata::LibraryStore;
use super::super::scanner::PendingThumb;
use super::super::thumbnails::thumb_path;

const PREVIEW_FALLBACKS: &[&str] = &["preview.jpg", "preview.jpeg", "preview.png", "preview.gif"];

pub(in crate::infrastructure::windows) struct WeScanOutput {
    pub items: Vec<wall_proto::WallpaperItem>,
    pub pending_thumbs: Vec<PendingThumb>,
    pub id_to_dir: HashMap<String, PathBuf>,
}

pub(in crate::infrastructure::windows) fn scan_workshop(
    workshop_dirs: &[PathBuf],
    cache_dir: &Path,
    store: &LibraryStore,
) -> WeScanOutput {
    let mut items = Vec::new();
    let mut pending_thumbs = Vec::new();
    let mut id_to_dir = HashMap::new();
    let mut seen_ids = HashSet::new();

    for root in workshop_dirs {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| entry.file_type().ok()?.is_dir().then(|| entry.path()))
            .collect();
        dirs.sort();

        for item_dir in dirs {
            let Some(we_id) = item_dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            if !seen_ids.insert(we_id.clone()) {
                continue;
            }
            let Ok(doc) = paper_control::we_project::read(&item_dir) else {
                continue;
            };
            let Some(preview_path) = resolve_preview_path(&item_dir, &doc) else {
                continue;
            };

            let project_json = item_dir.join("project.json");
            let Ok(preview_meta) = std::fs::metadata(&preview_path) else {
                continue;
            };
            let project_mtime = std::fs::metadata(&project_json)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            let preview_mtime = preview_meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            let mtime = project_mtime.max(preview_mtime);
            let filesize = preview_meta.len() as i64;

            let key = format!("we:{we_id}");
            let title = doc
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map_or_else(|| we_id.clone(), str::to_string);

            let expected_thumb = thumb_path(cache_dir, &key, preview_mtime, filesize);
            let cached = store.analysis.get(&key).filter(|entry| {
                entry.mtime == preview_mtime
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
                    let (w, h) = image::image_dimensions(&preview_path)
                        .map_or((0, 0), |(w, h)| (i64::from(w), i64::from(h)));
                    let thumb_ready = expected_thumb.is_file();
                    let thumb_str = if thumb_ready {
                        expected_thumb.to_string_lossy().into_owned()
                    } else {
                        let is_gif = preview_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("gif"));
                        let fallback = if !is_gif
                            && w > 0
                            && h > 0
                            && w <= 4096
                            && h <= 4096
                            && w.saturating_mul(h) <= 8 * 1024 * 1024
                        {
                            preview_path.to_string_lossy().into_owned()
                        } else {
                            expected_thumb.to_string_lossy().into_owned()
                        };
                        pending_thumbs.push(PendingThumb {
                            key: key.clone(),
                            source: preview_path.clone(),
                            dest: expected_thumb,
                            mtime: preview_mtime,
                            filesize,
                            is_video: false,
                        });
                        fallback
                    };
                    (w, h, 99, 0, 0, thumb_str, thumb_ready)
                };

            let tags = merge_tags(&doc, store.tags.get(&key));
            let colors = serde_json::json!({ "hue": hue }).to_string();

            id_to_dir.insert(we_id.clone(), item_dir);

            items.push(wall_proto::WallpaperItem {
                key: Some(key.clone()),
                name: Some(title),
                path: Some(project_json.to_string_lossy().into_owned()),
                kind: Some(wall_proto::kind::WE.to_string()),
                preview: Some(preview_path.to_string_lossy().into_owned()),
                thumb: Some(thumb),
                thumbnail_generated,
                steam_subscribed: true,
                favourite: Some(i64::from(store.favourites.contains(&key))),
                hidden: store.hidden.contains(&key),
                hue: Some(hue),
                sat: Some(sat),
                richness: Some(richness),
                tags,
                colors: Some(colors),
                we_id: Some(we_id),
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

    WeScanOutput { items, pending_thumbs, id_to_dir }
}

fn resolve_preview_path(item_dir: &Path, doc: &Value) -> Option<PathBuf> {
    if let Some(rel) = doc.get("preview").and_then(Value::as_str).map(str::trim)
        && !rel.is_empty()
        && let Some(path) = safe_child_file(item_dir, Path::new(rel))
    {
        return Some(path);
    }
    PREVIEW_FALLBACKS.iter().find_map(|name| safe_child_file(item_dir, Path::new(name)))
}

fn safe_child_file(dir: &Path, relative: &Path) -> Option<PathBuf> {
    if relative.is_absolute()
        || relative.components().any(|c| {
            matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))
        })
    {
        return None;
    }
    let candidate = dir.join(relative);
    candidate.is_file().then_some(candidate)
}

fn merge_tags(doc: &Value, user_tags: Option<&Vec<String>>) -> Option<String> {
    let mut merged: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = doc.get("tags").and_then(Value::as_array) {
        for tag in arr.iter().filter_map(Value::as_str) {
            let clean = tag.trim();
            if !clean.is_empty() && seen.insert(clean.to_ascii_lowercase()) {
                merged.push(clean.to_string());
            }
        }
    }
    if let Some(list) = user_tags {
        for tag in list {
            let clean = tag.trim();
            if !clean.is_empty() && seen.insert(clean.to_ascii_lowercase()) {
                merged.push(clean.to_string());
            }
        }
    }
    (!merged.is_empty()).then(|| serde_json::to_string(&merged).unwrap_or_default())
}

#[cfg(test)]
#[path = "scanner_tests.rs"]
mod tests;
