use std::path::Path;

use futures_channel::mpsc::UnboundedSender;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::infrastructure::runtime::Wake;

use super::http::{
    MAX_DOWNLOAD_BYTES, RemoteMediaWorkers, RemoteThumbJob, USER_AGENT, agent, ext_from_url,
    fetch_image_atomic, library_file_for_prefix, library_ids_for_prefix, primary_library_dir,
    publish_download_event, read_text, remote_thumb_path, require_source, safe_segment, send,
    source_referer,
};

const BING_HOST: &str = "https://www.bing.com";
const UNSPLASH_UTM: &str = "skwd-wall";

pub(super) struct CatalogItem {
    pub id: String,
    pub full_url: String,
    pub thumb_url: String,
    pub resolution: String,
    pub title: String,
    pub attribution: String,
    pub attribution_url: String,
    pub track_url: String,
}

pub(super) struct CatalogPage {
    pub results: Vec<CatalogItem>,
    pub last_page: u32,
    pub current_page: u32,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct BingImage {
    #[serde(default)]
    urlbase: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    startdate: String,
    #[serde(default)]
    copyright: String,
    #[serde(default)]
    copyrightlink: String,
    #[serde(default)]
    title: String,
}

#[derive(Deserialize)]
struct BingResp {
    #[serde(default)]
    images: Vec<BingImage>,
}

#[derive(Default, Deserialize)]
struct UnsplashUrls {
    #[serde(default)]
    full: String,
    #[serde(default)]
    raw: String,
    #[serde(default)]
    small: String,
    #[serde(default)]
    thumb: String,
}

#[derive(Default, Deserialize)]
struct UnsplashLinks {
    #[serde(default)]
    download_location: String,
    #[serde(default)]
    html: String,
}

#[derive(Default, Deserialize)]
struct UnsplashUser {
    #[serde(default)]
    name: String,
    #[serde(default)]
    links: UnsplashLinks,
}

#[derive(Default, Deserialize)]
struct UnsplashPhoto {
    #[serde(default)]
    id: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    urls: UnsplashUrls,
    #[serde(default)]
    links: UnsplashLinks,
    #[serde(default)]
    user: UnsplashUser,
}

#[derive(Default, Deserialize)]
struct UnsplashResp {
    #[serde(default)]
    total_pages: u32,
    #[serde(default)]
    results: Vec<UnsplashPhoto>,
    #[serde(default)]
    errors: Vec<String>,
}

#[derive(Default, Deserialize)]
struct PexelsSrc {
    #[serde(default)]
    original: String,
    #[serde(default)]
    large2x: String,
    #[serde(default)]
    large: String,
    #[serde(default)]
    medium: String,
}

#[derive(Default, Deserialize)]
struct PexelsPhoto {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    url: String,
    #[serde(default)]
    photographer: String,
    #[serde(default)]
    photographer_url: String,
    #[serde(default)]
    src: PexelsSrc,
    #[serde(default)]
    alt: String,
}

#[derive(Default, Deserialize)]
struct PexelsResp {
    #[serde(default)]
    photos: Vec<PexelsPhoto>,
    #[serde(default)]
    total_results: u32,
    #[serde(default)]
    next_page: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

pub(super) fn parse_bing_json(body: &str) -> Result<CatalogPage, String> {
    let resp: BingResp =
        serde_json::from_str(body).map_err(|err| format!("parse Bing response: {err}"))?;
    let abs = |path: &str| {
        if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{BING_HOST}{path}")
        }
    };
    let results = resp
        .images
        .into_iter()
        .filter(|img| !img.urlbase.is_empty() || !img.url.is_empty())
        .map(|img| {
            let base = if img.urlbase.is_empty() { &img.url } else { &img.urlbase };
            let full_url = if img.urlbase.is_empty() {
                abs(&img.url)
            } else {
                abs(&format!("{base}_UHD.jpg"))
            };
            let thumb_url = if img.urlbase.is_empty() {
                abs(&img.url)
            } else {
                abs(&format!("{base}_400x240.jpg"))
            };
            let id = img
                .urlbase
                .split_once("id=")
                .map(|(_, rest)| rest.split(['&', '?']).next().unwrap_or(rest))
                .filter(|s| !s.is_empty())
                .unwrap_or(&img.startdate)
                .to_string();
            CatalogItem {
                id,
                full_url,
                thumb_url,
                resolution: String::from("3840x2160"),
                title: img.title,
                attribution: img.copyright,
                attribution_url: img.copyrightlink,
                track_url: String::new(),
            }
        })
        .collect();
    Ok(CatalogPage { results, last_page: 1, current_page: 1, next_cursor: None })
}

pub(super) fn parse_unsplash_json(body: &str, page: u32) -> Result<CatalogPage, String> {
    let resp: UnsplashResp =
        serde_json::from_str(body).map_err(|err| format!("parse Unsplash response: {err}"))?;
    if let Some(err) = resp.errors.first() {
        return Err(format!("Unsplash error: {err}"));
    }
    let results = resp
        .results
        .into_iter()
        .filter_map(|photo| {
            let full_url = if photo.urls.full.is_empty() {
                photo.urls.raw
            } else {
                photo.urls.full
            };
            if full_url.is_empty() {
                return None;
            }
            let thumb_url = if photo.urls.small.is_empty() {
                photo.urls.thumb
            } else {
                photo.urls.small
            };
            let (attribution, attribution_url) = if photo.user.name.is_empty() {
                (String::new(), String::new())
            } else {
                let profile = photo.user.links.html;
                let link = if profile.is_empty() {
                    String::new()
                } else {
                    let sep = if profile.contains('?') { '&' } else { '?' };
                    format!("{profile}{sep}utm_source={UNSPLASH_UTM}&utm_medium=referral")
                };
                (format!("Photo by {} on Unsplash", photo.user.name), link)
            };
            Some(CatalogItem {
                id: photo.id,
                full_url,
                thumb_url,
                resolution: format!("{}x{}", photo.width, photo.height),
                title: String::new(),
                attribution,
                attribution_url,
                track_url: photo.links.download_location,
            })
        })
        .collect();
    Ok(CatalogPage {
        results,
        last_page: resp.total_pages.max(1),
        current_page: page.max(1),
        next_cursor: None,
    })
}

pub(super) fn parse_pexels_json(body: &str, page: u32, per_page: u32) -> Result<CatalogPage, String> {
    let resp: PexelsResp =
        serde_json::from_str(body).map_err(|err| format!("parse Pexels response: {err}"))?;
    if let Some(err) = resp.error {
        return Err(format!("Pexels error: {err}"));
    }
    let results = resp
        .photos
        .into_iter()
        .filter_map(|photo| {
            let full_url =
                [photo.src.original, photo.src.large2x, photo.src.large.clone(), photo.src.medium.clone()]
                    .into_iter()
                    .find(|u| !u.is_empty())?;
            let thumb_url = if photo.src.large.is_empty() { photo.src.medium } else { photo.src.large };
            let (attribution, attribution_url) = if photo.photographer.is_empty() {
                (String::new(), String::new())
            } else {
                let link = if photo.url.is_empty() { photo.photographer_url } else { photo.url };
                (format!("Photo by {} on Pexels", photo.photographer), link)
            };
            Some(CatalogItem {
                id: photo.id.to_string(),
                full_url,
                thumb_url,
                resolution: format!("{}x{}", photo.width, photo.height),
                title: photo.alt,
                attribution,
                attribution_url,
                track_url: String::new(),
            })
        })
        .collect();
    let pp = per_page.max(1);
    let last_page = if resp.total_results > 0 {
        resp.total_results.div_ceil(pp).max(1)
    } else if resp.next_page.as_deref().unwrap_or("").is_empty() {
        page.max(1)
    } else {
        page.max(1) + 1
    };
    Ok(CatalogPage { results, last_page, current_page: page.max(1), next_cursor: None })
}

pub(in crate::infrastructure::windows) fn list(
    source: &str,
    params: &Value,
    config: &Value,
    cache_dir: &Path,
    workers: &RemoteMediaWorkers,
) -> Result<Value, String> {
    let page = params.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
    let query = params.get("query").and_then(Value::as_str).unwrap_or_default();
    let generation = params.get("generation").and_then(Value::as_u64);

    let catalog_page = match source {
        "bing" => {
            let mkt = skwd_config::str_at(config, skwd_config::keys::sources::BING_MARKET, "en-US");
            let market = if mkt.trim().is_empty() { "en-US" } else { mkt.trim() };
            let req = agent()
                .get(&format!("{BING_HOST}/HPImageArchive.aspx"))
                .set("User-Agent", USER_AGENT)
                .query("format", "js")
                .query("idx", "0")
                .query("n", "8")
                .query("mkt", market);
            let body = read_text(req, "Bing")?;
            parse_bing_json(&body)?
        }
        "unsplash" => {
            let key = skwd_config::unsplash_access_key(config);
            if key.trim().is_empty() {
                return Err(String::from(
                    "No Unsplash access key. Add one in Settings > Sources (unsplash.com/developers)",
                ));
            }
            let q = if query.trim().is_empty() { "wallpaper" } else { query.trim() };
            let order_by = match params.get("order_by").and_then(Value::as_str) {
                Some("latest") => "latest",
                _ => "relevant",
            };
            let orientation = params
                .get("orientation")
                .and_then(Value::as_str)
                .filter(|v| matches!(*v, "landscape" | "portrait" | "squarish"))
                .unwrap_or_default();
            let color = params.get("color").and_then(Value::as_str).unwrap_or_default();
            let content_filter = match params.get("content_filter").and_then(Value::as_str) {
                Some("low") => "low",
                _ => "high",
            };
            let mut req = agent()
                .get("https://api.unsplash.com/search/photos")
                .set("User-Agent", USER_AGENT)
                .set("Authorization", &format!("Client-ID {key}"))
                .query("query", q)
                .query("page", &page.to_string())
                .query("per_page", "30")
                .query("order_by", order_by)
                .query("content_filter", content_filter);
            if !orientation.is_empty() {
                req = req.query("orientation", orientation);
            }
            if !color.is_empty() {
                req = req.query("color", color);
            }
            let body = read_text(req, "Unsplash")?;
            parse_unsplash_json(&body, page)?
        }
        "pexels" => {
            let key = skwd_config::pexels_api_key(config);
            if key.trim().is_empty() {
                return Err(String::from(
                    "No Pexels API key. Add one in Settings > Sources (pexels.com/api)",
                ));
            }
            let orientation = params
                .get("orientation")
                .and_then(Value::as_str)
                .filter(|v| matches!(*v, "landscape" | "portrait" | "square"))
                .unwrap_or_default();
            let size = params
                .get("size")
                .and_then(Value::as_str)
                .filter(|v| matches!(*v, "large" | "medium" | "small"))
                .unwrap_or_default();
            let color = params.get("color").and_then(Value::as_str).unwrap_or_default();
            let has_filters = !orientation.is_empty() || !size.is_empty() || !color.is_empty();
            let mut req = if query.trim().is_empty() && !has_filters {
                agent().get("https://api.pexels.com/v1/curated")
            } else {
                let q = if query.trim().is_empty() { "wallpaper" } else { query.trim() };
                agent().get("https://api.pexels.com/v1/search").query("query", q)
            };
            req = req
                .set("User-Agent", USER_AGENT)
                .set("Authorization", &key)
                .query("page", &page.to_string())
                .query("per_page", "30");
            if !orientation.is_empty() {
                req = req.query("orientation", orientation);
            }
            if !size.is_empty() {
                req = req.query("size", size);
            }
            if !color.is_empty() {
                req = req.query("color", color);
            }
            let body = read_text(req, "Pexels")?;
            parse_pexels_json(&body, page, 30)?
        }
        "pixiv" => super::pixiv::list(params, config)?,
        "youtube" => {
            return Err(String::from(
                "YouTube source requires yt-dlp and is not implemented on Windows yet",
            ));
        }
        other => return Err(format!("unknown external source: {other}")),
    };

    let folders = skwd_config::library_folders(config);
    let local_ids = library_ids_for_prefix(&folders, source);
    let mut thumb_jobs = Vec::with_capacity(catalog_page.results.len());
    let items: Vec<wall_proto::sources::ListItem> = catalog_page
        .results
        .into_iter()
        .map(|item| {
            let thumb_dest = remote_thumb_path(cache_dir, source, &item.id, &item.thumb_url);
            let thumb_path = thumb_dest.to_string_lossy().into_owned();
            if !item.thumb_url.is_empty() {
                thumb_jobs.push(RemoteThumbJob {
                    source: source.to_string(),
                    id: item.id.clone(),
                    url: item.thumb_url.clone(),
                    dest: thumb_dest,
                });
            }
            let downloaded = local_ids.contains(&safe_segment(&item.id)) || local_ids.contains(&item.id);
            wall_proto::sources::ListItem {
                id: item.id,
                full_url: item.full_url,
                thumb_url: item.thumb_url,
                thumb_path,
                resolution: item.resolution,
                title: item.title,
                attribution: item.attribution,
                attribution_url: item.attribution_url,
                track_url: item.track_url,
                downloaded,
                ..wall_proto::sources::ListItem::default()
            }
        })
        .collect();

    workers.enqueue_thumbs(thumb_jobs);
    Ok(json!(wall_proto::sources::ListResult {
        generation,
        results: items,
        last_page: catalog_page.last_page,
        current_page: catalog_page.current_page,
        next_cursor: catalog_page.next_cursor,
    }))
}

pub(in crate::infrastructure::windows) fn download(
    source: &str,
    id: &str,
    full_url: &str,
    track_url: &str,
    config: &Value,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, String> {
    if !matches!(source, "bing" | "unsplash" | "pexels" | "pixiv") {
        return Err(format!("download for source '{source}' is not supported on Windows"));
    }
    require_source(source, full_url)?;
    let folders = skwd_config::library_folders(config);
    if let Some(existing) = library_file_for_prefix(&folders, source, id) {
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
    let dest = dest_dir.join(format!("{}-{}.{ext}", safe_segment(source), safe_segment(id)));
    let source_owned = source.to_string();
    let id_owned = id.to_string();
    let url_owned = full_url.to_string();
    let track_owned = track_url.to_string();
    let unsplash_key = skwd_config::unsplash_access_key(config);
    let wake = wake_tx.clone();

    std::thread::Builder::new()
        .name("win-source-dl".into())
        .spawn(move || {
            publish_download_event(
                &wake,
                &wall_proto::DownloadEvent::new(&id_owned, wall_proto::dl_status::DOWNLOADING),
            );
            let policy_source = source_owned.clone();
            let referer = source_referer(&source_owned);
            let policy = move |u: &str| require_source(&policy_source, u);
            match fetch_image_atomic(&url_owned, &dest, MAX_DOWNLOAD_BYTES, referer, &policy) {
                Ok(()) => {
                    if source_owned == "unsplash"
                        && !track_owned.is_empty()
                        && !unsplash_key.is_empty()
                        && require_source("unsplash", &track_owned).is_ok()
                    {
                        let req = agent()
                            .get(&track_owned)
                            .set("User-Agent", USER_AGENT)
                            .set("Authorization", &format!("Client-ID {unsplash_key}"));
                        let _ = send(req, "Unsplash track");
                    }
                    publish_download_event(
                        &wake,
                        &wall_proto::DownloadEvent {
                            path: Some(dest.to_string_lossy().into_owned()),
                            ..wall_proto::DownloadEvent::new(&id_owned, wall_proto::dl_status::DONE)
                        },
                    );
                }
                Err(err) => publish_download_event(
                    &wake,
                    &wall_proto::DownloadEvent {
                        error: Some(err),
                        ..wall_proto::DownloadEvent::new(&id_owned, wall_proto::dl_status::ERROR)
                    },
                ),
            }
        })
        .map_err(|err| format!("spawn source download thread: {err}"))?;

    Ok(json!({ "id": id, "status": "started" }))
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
