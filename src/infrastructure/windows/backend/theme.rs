use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};

use super::super::scanner::read_config_json;

const MAX_CACHE_ENTRIES: usize = 256;

pub(super) fn handle_theme_preview(params: &Value, cache: &mut HashMap<String, Value>) -> Value {
    let image_path = params.get("image").and_then(Value::as_str).unwrap_or_default();
    let config = read_config_json();
    let dark = skwd_config::theme_mode(&config) != "light";
    let cache_key = format!("{image_path}|{}", if dark { "dark" } else { "light" });
    if let Some(cached) = cache.get(&cache_key) {
        return cached.clone();
    }
    let result = compute_theme_preview(Path::new(image_path), dark)
        .unwrap_or_else(|| json!({ "colors": [] }));
    if cache.len() >= MAX_CACHE_ENTRIES {
        cache.clear();
    }
    cache.insert(cache_key, result.clone());
    result
}

fn compute_theme_preview(path: &Path, dark: bool) -> Option<Value> {
    if !path.is_file() {
        return None;
    }
    let mut reader = image::ImageReader::open(path)
        .ok()
        .and_then(|r| r.with_guessed_format().ok())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let small = decoded.resize_exact(96, 54, image::imageops::FilterType::Triangle).to_rgba8();
    let dominant = skwd_palette::quantize(small.as_raw(), 8);
    if dominant.is_empty() {
        return None;
    }
    let palette = skwd_palette::derive(&dominant, dark);
    let colors: Vec<String> = dominant.iter().take(6).map(|color| color.hex()).collect();
    Some(json!({
        "colors": colors,
        "palette": palette.to_value(),
    }))
}
