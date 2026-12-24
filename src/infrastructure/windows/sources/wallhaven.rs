use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

use futures_channel::mpsc::UnboundedSender;

use crate::infrastructure::runtime::Wake;

use super::http::{
    MAX_DOWNLOAD_BYTES, RemoteMediaWorkers, RemoteThumbJob, USER_AGENT, agent, ext_from_url,
    fetch_image_atomic, library_file_for_prefix, library_ids_for_prefix, primary_library_dir,
    publish_download_event, read_text, remote_preview_path, remote_thumb_path, require_source,
    safe_segment, validate_image_file,
};

#[derive(Deserialize)]
struct ApiThumbs {
    #[serde(default)]
    small: String,
    #[serde(default)]
    large: String,
}

#[derive(Deserialize)]
struct ApiItem {
    id: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    resolution: String,
    #[serde(default)]
    file_size: u64,
    #[serde(default)]
    purity: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    thumbs: Option<ApiThumbs>,
}

#[derive(Deserialize)]
struct ApiMeta {
    last_page: Option<u32>,
    current_page: Option<u32>,
}

#[derive(Deserialize)]
struct ApiSearchResp {
    error: Option<String>,
    data: Option<Vec<ApiItem>>,
    meta: Option<ApiMeta>,
}

#[derive(Deserialize)]
struct ApiCollection {
    id: u64,
    #[serde(default)]
    label: String,
    #[serde(default)]
    count: u64,
}

#[derive(Deserialize)]
struct ApiCollectionsResp {
    #[serde(default)]
    data: Vec<ApiCollection>,
}

pub(super) struct WhItem {
    pub id: String,
    pub full_url: String,
    pub thumb_large: String,
    pub resolution: String,
    pub file_size: u64,
    pub purity: String,
    pub category: String,
}

pub(super) struct WhPage {
    pub results: Vec<WhItem>,
    pub last_page: u32,
    pub current_page: u32,
}

pub(super) fn parse_search_json(body: &str) -> Result<WhPage, String> {
    let resp: ApiSearchResp =
        serde_json::from_str(body).map_err(|err| format!("parse Wallhaven response: {err}"))?;
    if let Some(err) = resp.error {
        return Err(format!("Wallhaven error: {err}"));
    }
    let results = resp
        .data
        .unwrap_or_default()
        .into_iter()
        .map(|item| {
            let thumb_large = item
                .thumbs
                .map(|t| if t.large.is_empty() { t.small } else { t.large })
                .unwrap_or_default();
            WhItem {
                id: item.id,
                full_url: item.path,
                thumb_large,
                resolution: item.resolution,
                file_size: item.file_size,
                purity: item.purity,
                category: item.category,
            }
        })
        .collect();
    let meta = resp.meta;
    Ok(WhPage {
        results,
        last_page: meta.as_ref().and_then(|m| m.last_page).unwrap_or(1),
        current_page: meta.and_then(|m| m.current_page).unwrap_or(1),
    })
}

pub(super) fn within_max(resolution: &str, atmost: &str) -> bool {
    let Some((mw, mh)) = parse_wxh(atmost) else {
        return true;
    };
    match parse_wxh(resolution) {
        Some((w, h)) => w <= mw && h <= mh,
        None => true,
    }
}

fn parse_wxh(text: &str) -> Option<(u64, u64)> {
    let (w, h) = text.trim().split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

pub(in crate::infrastructure::windows) fn search(
    params: &Value,
    config: &Value,
    cache_dir: &Path,
    workers: &RemoteMediaWorkers,
) -> Result<Value, String> {
    let str_param = |key: &str, default: &str| {
        params.get(key).and_then(Value::as_str).unwrap_or(default).to_string()
    };
    let query = str_param("query", "");
    let categories = str_param("categories", "111");
    let purity = str_param("purity", "100");
    let sorting = str_param("sorting", "toplist");
    let order = str_param("order", "desc");
    let top_range = str_param("topRange", "1M");
    let atleast = str_param("atleast", "");
    let atmost = str_param("atmost", "");
    let resolutions = str_param("resolutions", "");
    let ratios = str_param("ratios", "");
    let colors = str_param("colors", "");
    let collection = str_param("collection", "");
    let page = params.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
    let generation = params.get("generation").and_then(Value::as_u64);

    let api_key = skwd_config::str_at(config, skwd_config::keys::wallhaven::API_KEY, "");
    let mut req = if collection.is_empty() {
        let mut r = agent()
            .get("https://wallhaven.cc/api/v1/search")
            .set("User-Agent", USER_AGENT)
            .query("categories", &categories)
            .query("purity", &purity)
            .query("sorting", &sorting)
            .query("order", &order)
            .query("page", &page.to_string());
        if !query.is_empty() {
            r = r.query("q", &query);
        }
        if sorting == "toplist" && !top_range.is_empty() {
            r = r.query("topRange", &top_range);
        }
        if !resolutions.is_empty() {
            r = r.query("resolutions", &resolutions);
        } else if !atleast.is_empty() {
            r = r.query("atleast", &atleast);
        }
        if !ratios.is_empty() {
            r = r.query("ratios", &ratios);
        }
        if !colors.is_empty() {
            r = r.query("colors", &colors);
        }
        r
    } else {
        let username = skwd_config::str_at(config, skwd_config::keys::wallhaven::USERNAME, "");
        if username.trim().is_empty() {
            return Err(String::from("set your Wallhaven username in Settings first"));
        }
        let user_seg = safe_segment(&username);
        let col_seg = safe_segment(&collection);
        agent()
            .get(&format!("https://wallhaven.cc/api/v1/collections/{user_seg}/{col_seg}"))
            .set("User-Agent", USER_AGENT)
            .query("page", &page.to_string())
            .query("purity", &purity)
    };
    if !api_key.is_empty() {
        req = req.query("apikey", &api_key);
    }

    let body = read_text(req, "Wallhaven")?;
    let mut parsed = parse_search_json(&body)?;
    if !atmost.is_empty() {
        parsed.results.retain(|item| within_max(&item.resolution, &atmost));
    }

    let folders = skwd_config::library_folders(config);
    let local_ids = library_ids_for_prefix(&folders, "wallhaven");

    let mut thumb_jobs = Vec::with_capacity(parsed.results.len());
    let items: Vec<wall_proto::sources::ListItem> = parsed
        .results
        .into_iter()
        .map(|item| {
            let thumb_dest = remote_thumb_path(cache_dir, "wallhaven", &item.id, &item.thumb_large);
            let thumb_path = thumb_dest.to_string_lossy().into_owned();
            if !item.thumb_large.is_empty() {
                thumb_jobs.push(RemoteThumbJob {
                    source: String::from("wallhaven"),
                    id: item.id.clone(),
                    url: item.thumb_large.clone(),
                    dest: thumb_dest,
                });
            }
            let downloaded = local_ids.contains(&item.id);
            wall_proto::sources::ListItem {
                id: item.id,
                full_url: item.full_url,
                thumb_url: item.thumb_large,
                thumb_path,
                resolution: item.resolution,
                file_size: item.file_size,
                purity: item.purity,
                category: item.category,
                downloaded,
                ..wall_proto::sources::ListItem::default()
            }
        })
        .collect();

    workers.enqueue_thumbs(thumb_jobs);
    Ok(json!(wall_proto::sources::ListResult {
        generation,
        results: items,
        last_page: parsed.last_page,
        current_page: parsed.current_page,
        next_cursor: None,
    }))
}

pub(in crate::infrastructure::windows) fn collections(config: &Value) -> Result<Value, String> {
    let username = skwd_config::str_at(config, skwd_config::keys::wallhaven::USERNAME, "");
    if username.trim().is_empty() {
        return Err(String::from("set your Wallhaven username in Settings first"));
    }
    let api_key = skwd_config::str_at(config, skwd_config::keys::wallhaven::API_KEY, "");
    let user_seg = safe_segment(&username);
    let mut req = agent()
        .get(&format!("https://wallhaven.cc/api/v1/collections/{user_seg}"))
        .set("User-Agent", USER_AGENT);
    if !api_key.is_empty() {
        req = req.query("apikey", &api_key);
    }
    let body = read_text(req, "Wallhaven")?;
    let parsed: ApiCollectionsResp = serde_json::from_str(&body)
        .map_err(|err| format!("parse Wallhaven collections: {err}"))?;
    let items: Vec<Value> = parsed
        .data
        .into_iter()
        .map(|col| json!({ "id": col.id, "label": col.label, "count": col.count }))
        .collect();
    Ok(json!({ "collections": items }))
}

pub(in crate::infrastructure::windows) fn download(
    id: &str,
    full_url: &str,
    config: &Value,
    cache_dir: &Path,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, String> {
    require_source("wallhaven", full_url)?;
    let folders = skwd_config::library_folders(config);
    if let Some(existing) = library_file_for_prefix(&folders, "wallhaven", id) {
        let path_str = existing.to_string_lossy().into_owned();
        publish_download_event(
            wake_tx,
            &wall_proto::DownloadEvent {
                path: Some(path_str.clone()),
                ..wall_proto::DownloadEvent::new(id, wall_proto::dl_status::DONE)
            },
        );
        return Ok(json!({ "id": id, "status": "exists", "path": path_str }));
    }

    let dest_dir = primary_library_dir(config);
    let ext = ext_from_url(full_url);
    let dest = dest_dir.join(format!("wallhaven-{}.{ext}", safe_segment(id)));
    let cached_preview = remote_preview_path(cache_dir, "wallhaven", id, full_url);
    let id_owned = id.to_string();
    let url_owned = full_url.to_string();
    let wake = wake_tx.clone();

    std::thread::Builder::new()
        .name("win-wallhaven-dl".into())
        .spawn(move || {
            publish_download_event(
                &wake,
                &wall_proto::DownloadEvent::new(&id_owned, wall_proto::dl_status::DOWNLOADING),
            );
            let result = (|| -> Result<(), String> {
                if cached_preview.is_file() && validate_image_file(&cached_preview).is_ok() {
                    if let Some(parent) = dest.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::copy(&cached_preview, &dest).is_ok() {
                        return Ok(());
                    }
                }
                let policy = |u: &str| require_source("wallhaven", u);
                fetch_image_atomic(&url_owned, &dest, MAX_DOWNLOAD_BYTES, None, &policy)
            })();
            match result {
                Ok(()) => publish_download_event(
                    &wake,
                    &wall_proto::DownloadEvent {
                        path: Some(dest.to_string_lossy().into_owned()),
                        ..wall_proto::DownloadEvent::new(&id_owned, wall_proto::dl_status::DONE)
                    },
                ),
                Err(err) => publish_download_event(
                    &wake,
                    &wall_proto::DownloadEvent {
                        error: Some(err),
                        ..wall_proto::DownloadEvent::new(&id_owned, wall_proto::dl_status::ERROR)
                    },
                ),
            }
        })
        .map_err(|err| format!("spawn wallhaven download thread: {err}"))?;

    Ok(json!({ "id": id, "status": "started" }))
}

#[cfg(test)]
#[path = "wallhaven_tests.rs"]
mod tests;
