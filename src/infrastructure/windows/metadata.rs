use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const STORE_FILENAME: &str = "windows-library.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct CachedAnalysis {
    pub mtime: i64,
    pub filesize: i64,
    pub width: i64,
    pub height: i64,
    #[serde(default)]
    pub duration_ms: i64,
    pub hue: i64,
    pub sat: i64,
    pub richness: i64,
    pub thumb: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct LastActiveWallpaper {
    pub kind: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub we_id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct LibraryStore {
    #[serde(default)]
    pub favourites: HashSet<String>,
    #[serde(default)]
    pub hidden: HashSet<String>,
    #[serde(default)]
    pub tags: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub apply_counts: HashMap<String, i64>,
    #[serde(default)]
    pub last_applied: HashMap<String, i64>,
    #[serde(default)]
    pub analysis: HashMap<String, CachedAnalysis>,
    #[serde(default)]
    pub we_properties: HashMap<String, HashMap<String, serde_json::Value>>,
    #[serde(default)]
    pub last_active: Option<LastActiveWallpaper>,
}

impl LibraryStore {
    pub(super) fn path(cache_dir: &Path) -> PathBuf {
        cache_dir.join(STORE_FILENAME)
    }

    pub(super) fn load(cache_dir: &Path) -> Self {
        let path = Self::path(cache_dir);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_else(|err| {
            log::warn!("windows library store parse failed ({}): {err}", path.display());
            Self::default()
        })
    }

    pub(super) fn save(&self, cache_dir: &Path) {
        let path = Self::path(cache_dir);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(bytes) = serde_json::to_vec_pretty(self) else {
            return;
        };
        if let Err(err) = skwd_config::atomic_write(&path, &bytes) {
            log::warn!("windows library store save failed ({}): {err}", path.display());
        }
    }

    pub(super) fn set_favourite(&mut self, key: &str, favourite: bool) {
        if favourite {
            self.favourites.insert(key.to_string());
        } else {
            self.favourites.remove(key);
        }
    }

    pub(super) fn set_hidden(&mut self, key: &str, hidden: bool) {
        if hidden {
            self.hidden.insert(key.to_string());
        } else {
            self.hidden.remove(key);
        }
    }

    pub(super) fn set_tags(&mut self, key: &str, tags: Vec<String>) {
        if tags.is_empty() {
            self.tags.remove(key);
        } else {
            self.tags.insert(key.to_string(), tags);
        }
    }

    pub(super) fn record_apply(&mut self, key: &str) {
        let count = self.apply_counts.entry(key.to_string()).or_insert(0);
        *count += 1;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.last_applied.insert(key.to_string(), now);
    }

    pub(super) fn set_we_property(
        &mut self,
        we_id: &str,
        name: &str,
        value: serde_json::Value,
    ) {
        if value.is_null() {
            if let Some(map) = self.we_properties.get_mut(we_id) {
                map.remove(name);
                if map.is_empty() {
                    self.we_properties.remove(we_id);
                }
            }
            return;
        }
        self.we_properties
            .entry(we_id.to_string())
            .or_default()
            .insert(name.to_string(), value);
    }

    pub(super) fn reset_we_properties(&mut self, we_id: &str) {
        self.we_properties.remove(we_id);
    }

    pub(super) fn set_last_active(&mut self, active: LastActiveWallpaper) {
        self.last_active = Some(active);
    }

    pub(super) fn clear_last_active_if_key(&mut self, key: &str) {
        if self.last_active.as_ref().is_some_and(|active| active.key == key) {
            self.last_active = None;
        }
    }
}

#[cfg(test)]
#[path = "metadata_tests.rs"]
mod tests;
