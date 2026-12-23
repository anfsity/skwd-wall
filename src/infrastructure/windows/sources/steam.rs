use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde::Deserialize;
use serde_json::{Value, json};
use wall_proto::sources::{WorkshopDetails, WorkshopGallery};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use crate::infrastructure::runtime::Wake;

use super::super::thumbnails::stable_hash;
use super::http::{
    RemoteMediaWorkers, RemoteThumbJob, USER_AGENT, agent, publish_download_event, read_text,
    remote_thumb_path, require_source, send_ipc_event,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const APP_ID: &str = "431960";
const STEAM_SOURCE: &str = wall_proto::sources::Provider::Steam.key();

static INFLIGHT_STEAM_DL: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

#[derive(Debug, Deserialize)]
pub(super) struct HelperSearchItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub preview_url: String,
    #[serde(default)]
    pub file_size: u64,
    #[serde(default)]
    pub tags: String,
    #[serde(default)]
    pub workshop: WorkshopDetails,
}

#[derive(Debug, Deserialize)]
struct HelperEventLine {
    #[serde(default)]
    id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    progress: f64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    folder: String,
}

#[derive(Deserialize)]
struct WebApiTag {
    #[serde(default)]
    tag: String,
}

#[derive(Deserialize)]
struct WebApiItem {
    #[serde(default)]
    publishedfileid: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    preview_url: String,
    #[serde(default)]
    file_size: Value,
    #[serde(default)]
    creator: String,
    #[serde(default, alias = "description")]
    file_description: String,
    #[serde(default)]
    subscriptions: Option<u64>,
    #[serde(default)]
    time_created: u64,
    #[serde(default)]
    time_updated: u64,
    #[serde(default)]
    votes_up: Option<u32>,
    #[serde(default)]
    votes_down: Option<u32>,
    #[serde(default)]
    tags: Vec<WebApiTag>,
}

#[derive(Deserialize)]
struct WebApiResponseBody {
    #[serde(default)]
    total: u32,
    #[serde(default)]
    publishedfiledetails: Vec<WebApiItem>,
}

#[derive(Deserialize)]
struct WebApiEnvelope {
    #[serde(default)]
    response: Option<WebApiResponseBody>,
}

pub(in crate::infrastructure::windows) fn is_helper_available() -> bool {
    find_helper().is_some()
}

pub(in crate::infrastructure::windows) fn is_steam_running() -> bool {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return false;
    };
    if snapshot.is_invalid() {
        return false;
    }
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = false;
    if unsafe { Process32FirstW(snapshot, &raw mut entry) }.is_ok() {
        loop {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if name.eq_ignore_ascii_case("steam.exe") {
                found = true;
                break;
            }
            if unsafe { Process32NextW(snapshot, &raw mut entry) }.is_err() {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    found
}

pub(in crate::infrastructure::windows) fn preview_cache_id(id: &str, url: &str) -> String {
    format!("{id}-{:016x}", stable_hash(url.as_bytes()))
}

pub(in crate::infrastructure::windows) fn require_workshop_preview(url: &str) -> Result<(), String> {
    require_source(STEAM_SOURCE, url).or_else(|_| require_source("youtube", url))
}

pub(super) fn find_helper() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(env_path) = std::env::var("SKWD_STEAM_BIN") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("skwd-steam.exe"));
        // Dev layout: <workspace>/skwd-wall/target/{debug,release}/skwd-wall.exe
        for ancestor in dir.ancestors().take(4) {
            let deck = ancestor.join("skwd-deck");
            if deck.is_dir() {
                candidates.push(deck.join("target").join("release").join("skwd-steam.exe"));
                candidates.push(deck.join("target").join("debug").join("skwd-steam.exe"));
            }
        }
    }
    if let Some(workspace) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        let deck = workspace.join("skwd-deck");
        candidates.push(deck.join("target").join("release").join("skwd-steam.exe"));
        candidates.push(deck.join("target").join("debug").join("skwd-steam.exe"));
    }

    candidates.into_iter().find(|exe| is_valid_helper_binary(exe))
}

fn is_valid_helper_binary(exe: &Path) -> bool {
    if !exe.is_file() {
        return false;
    }
    let Some(dir) = exe.parent() else {
        return false;
    };
    dir.join("steam_api64.dll").is_file() || dir.join("steam_api.dll").is_file()
}

pub(super) fn parse_helper_search_output(stdout: &str) -> Result<Vec<HelperSearchItem>, String> {
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(err) = value.get("error").and_then(Value::as_str) {
            return Err(err.to_string());
        }
        if let Some(results) = value.get("results") {
            return serde_json::from_value::<Vec<HelperSearchItem>>(results.clone())
                .map_err(|err| format!("decode skwd-steam search results: {err}"));
        }
    }
    Err(String::from("skwd-steam returned no JSON search payload"))
}

fn run_helper_search(
    helper: &Path,
    query: &str,
    query_type: u64,
    days: u64,
    tags: &[String],
    excluded_tags: &[String],
    page: u32,
) -> Result<Vec<HelperSearchItem>, String> {
    let payload = json!({
        "query": query,
        "query_type": query_type,
        "days": days,
        "tags": tags,
        "excluded_tags": excluded_tags,
        "page": page,
    });
    let json_arg = serde_json::to_string(&payload)
        .map_err(|err| format!("serialize skwd-steam query: {err}"))?;
    let mut cmd = Command::new(helper);
    cmd.args(["search", &json_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = helper.parent() {
        cmd.current_dir(dir);
    }
    let output = cmd.output().map_err(|err| format!("spawn {}: {err}", helper.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_helper_search_output(&stdout)
}

fn run_web_api_search(
    api_key: &str,
    query: &str,
    query_type: u64,
    days: u64,
    tags: &[String],
    excluded_tags: &[String],
    page: u32,
) -> Result<(Vec<HelperSearchItem>, u32), String> {
    let mut req = agent()
        .get("https://api.steampowered.com/IPublishedFileService/QueryFiles/v1/")
        .set("User-Agent", USER_AGENT)
        .query("key", api_key)
        .query("appid", APP_ID)
        .query("query_type", &query_type.to_string())
        .query("numperpage", "30")
        .query("page", &page.max(1).to_string())
        .query("return_previews", "true")
        .query("return_tags", "true")
        .query("return_vote_data", "true")
        .query("match_all_tags", "true");
    if !query.is_empty() {
        req = req.query("search_text", query);
    }
    if query_type == 3 && days > 0 {
        req = req.query("days", &days.clamp(1, 7).to_string());
    }
    for (idx, tag) in tags.iter().filter(|t| !t.is_empty()).enumerate() {
        req = req.query(&format!("requiredtags[{idx}]"), tag);
    }
    for (idx, tag) in excluded_tags.iter().filter(|t| !t.is_empty()).enumerate() {
        req = req.query(&format!("excludedtags[{idx}]"), tag);
    }

    let body = read_text(req, "Steam Web API")?;
    let parsed: WebApiEnvelope =
        serde_json::from_str(&body).map_err(|err| format!("parse Steam Web API response: {err}"))?;
    let Some(resp) = parsed.response else {
        return Ok((Vec::new(), 1));
    };
    let last_page = resp.total.div_ceil(30).max(1);
    let items = resp
        .publishedfiledetails
        .into_iter()
        .filter(|it| !it.publishedfileid.is_empty())
        .map(|it| {
            let file_size = it
                .file_size
                .as_u64()
                .or_else(|| it.file_size.as_str().and_then(|s| s.parse::<u64>().ok()))
                .unwrap_or(0);
            let tags_joined = it
                .tags
                .into_iter()
                .map(|t| t.tag)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            HelperSearchItem {
                id: it.publishedfileid,
                title: it.title,
                preview_url: it.preview_url,
                file_size,
                tags: tags_joined,
                workshop: WorkshopDetails {
                    description: it.file_description,
                    creator_id: it.creator,
                    creator_name: String::new(),
                    subscriptions: it.subscriptions,
                    votes_up: it.votes_up,
                    votes_down: it.votes_down,
                    time_created: it.time_created,
                    time_updated: it.time_updated,
                    previews: Vec::new(),
                },
            }
        })
        .collect();
    Ok((items, last_page))
}

pub(in crate::infrastructure::windows) fn search(
    params: &Value,
    config: &Value,
    local_we_ids: &HashSet<String>,
    cache_dir: &Path,
    workers: &RemoteMediaWorkers,
) -> Result<Value, String> {
    if !skwd_config::steam_enabled(config) {
        return Err(String::from("Steam / Wallpaper Engine feature is disabled"));
    }
    let string_array = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let raw_query = params.get("query").and_then(Value::as_str).unwrap_or_default().trim();
    let exact_id = wall_proto::workshop_id(raw_query);
    let query = exact_id.map_or_else(|| raw_query.to_string(), |id| id.to_string());
    let query_type = match params.get("query_type").and_then(Value::as_u64).unwrap_or(3) {
        v @ (0 | 1 | 3 | 9 | 21) => v,
        _ => 3,
    };
    let days = params.get("days").and_then(Value::as_u64).unwrap_or(7);
    let tags = string_array("tags");
    let excluded_tags = string_array("excluded_tags");
    let page = params.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
    let generation = params.get("generation").and_then(Value::as_u64);

    if exact_id.is_some() && page > 1 {
        return Ok(json!(wall_proto::sources::ListResult {
            generation,
            results: Vec::new(),
            last_page: 1,
            current_page: page,
            next_cursor: None,
        }));
    }

    let backend = skwd_config::str_at(config, skwd_config::keys::steam::BACKEND, "steam");
    let api_key = skwd_config::str_at(config, skwd_config::keys::steam::API_KEY, "");

    let (results, last_page) = if backend == "steam" {
        if let Some(helper) = find_helper() {
            let rows = run_helper_search(
                &helper,
                &query,
                query_type,
                days,
                &tags,
                &excluded_tags,
                page,
            )?;
            let last = if exact_id.is_some() || rows.is_empty() {
                page
            } else {
                page + 1
            };
            (rows, last)
        } else if !api_key.trim().is_empty() {
            run_web_api_search(&api_key, &query, query_type, days, &tags, &excluded_tags, page)?
        } else {
            return Err(String::from(
                "skwd-steam.exe helper not found next to skwd-wall.exe; build skwd-steam or set a Steam Web API key in Settings",
            ));
        }
    } else if !api_key.trim().is_empty() {
        run_web_api_search(&api_key, &query, query_type, days, &tags, &excluded_tags, page)?
    } else if let Some(helper) = find_helper() {
        let rows =
            run_helper_search(&helper, &query, query_type, days, &tags, &excluded_tags, page)?;
        let last = if exact_id.is_some() || rows.is_empty() { page } else { page + 1 };
        (rows, last)
    } else {
        return Err(String::from(
            "Steam Web API key is missing and skwd-steam.exe helper was not found",
        ));
    };

    let mut thumb_jobs = Vec::with_capacity(results.len());
    let items: Vec<wall_proto::sources::ListItem> = results
        .into_iter()
        .map(|item| {
            let thumb_dest = remote_thumb_path(cache_dir, STEAM_SOURCE, &item.id, &item.preview_url);
            let thumb_path = thumb_dest.to_string_lossy().into_owned();
            if !item.preview_url.is_empty() {
                thumb_jobs.push(RemoteThumbJob {
                    source: STEAM_SOURCE.to_string(),
                    id: item.id.clone(),
                    url: item.preview_url.clone(),
                    dest: thumb_dest,
                });
            }
            let downloaded = local_we_ids.contains(&item.id);
            wall_proto::sources::ListItem {
                id: item.id,
                full_url: item.preview_url.clone(),
                thumb_url: item.preview_url,
                thumb_path,
                file_size: item.file_size,
                category: item.tags,
                title: item.title,
                downloaded,
                workshop: Some(item.workshop),
                ..wall_proto::sources::ListItem::default()
            }
        })
        .collect();

    workers.enqueue_thumbs(thumb_jobs);
    Ok(json!(wall_proto::sources::ListResult {
        generation,
        results: items,
        last_page: if exact_id.is_some() { 1 } else { last_page },
        current_page: if exact_id.is_some() { 1 } else { page },
        next_cursor: None,
    }))
}

pub(in crate::infrastructure::windows) fn details(
    id: &str,
    config: &Value,
) -> Result<Value, String> {
    if !skwd_config::steam_enabled(config) {
        return Err(String::from("Steam / Wallpaper Engine feature is disabled"));
    }
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(String::from("missing or invalid workshop id"));
    }
    let Some(helper) = find_helper() else {
        return Err(String::from("skwd-steam.exe helper not found"));
    };
    let rows = run_helper_search(&helper, id, 3, 7, &[], &[], 1)?;
    let Some(item) = rows.into_iter().next() else {
        return Err(String::from("Steam Workshop item is unavailable"));
    };
    Ok(json!(WorkshopGallery {
        id: id.to_string(),
        source: STEAM_SOURCE.to_string(),
        creator_name: item.workshop.creator_name,
        previews: item.workshop.previews,
    }))
}

pub(in crate::infrastructure::windows) fn download(
    id: &str,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(String::from("missing or invalid workshop id"));
    }
    {
        let guard = we_id_to_dir.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(dir) = guard.get(id)
            && dir.join("project.json").is_file()
        {
            publish_download_event(
                wake_tx,
                &wall_proto::DownloadEvent {
                    progress: Some(1.0),
                    path: Some(dir.to_string_lossy().into_owned()),
                    ..wall_proto::DownloadEvent::new(id, wall_proto::dl_status::DONE)
                },
            );
            return Ok(json!({ "id": id, "status": "exists" }));
        }
    }

    let Some(helper) = find_helper() else {
        return Err(String::from(
            "skwd-steam.exe helper not found next to skwd-wall.exe; run scripts/install-windows.ps1 or build skwd-steam",
        ));
    };

    let inserted = {
        let mut guard = INFLIGHT_STEAM_DL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(id.to_string())
    };
    if !inserted {
        return Ok(json!({ "id": id, "status": "in_progress" }));
    }

    let id_owned = id.to_string();
    let dir_map = Arc::clone(we_id_to_dir);
    let wake = wake_tx.clone();
    std::thread::Builder::new()
        .name("win-steam-dl".into())
        .spawn(move || {
            run_steam_download_worker(&helper, &id_owned, &dir_map, &wake);
            let mut guard = INFLIGHT_STEAM_DL
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.remove(&id_owned);
        })
        .map_err(|err| format!("spawn skwd-steam download thread: {err}"))?;

    Ok(json!({ "id": id, "status": "started" }))
}

fn run_steam_download_worker(
    helper: &Path,
    id: &str,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    wake_tx: &UnboundedSender<Wake>,
) {
    publish_download_event(
        wake_tx,
        &wall_proto::DownloadEvent {
            progress: Some(0.0),
            message: Some(String::from("Starting Steam download...")),
            ..wall_proto::DownloadEvent::new(id, wall_proto::dl_status::DOWNLOADING)
        },
    );

    let mut cmd = Command::new(helper);
    cmd.arg(id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = helper.parent() {
        cmd.current_dir(dir);
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            publish_download_event(
                wake_tx,
                &wall_proto::DownloadEvent {
                    error: Some(format!("spawn skwd-steam failed: {err}")),
                    ..wall_proto::DownloadEvent::new(id, wall_proto::dl_status::ERROR)
                },
            );
            return;
        }
    };

    let mut terminal_sent = false;
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<HelperEventLine>(trimmed) else {
                continue;
            };
            let ev_id = if ev.id.is_empty() { id } else { ev.id.as_str() };
            match ev.status.as_str() {
                "downloading" => {
                    publish_download_event(
                        wake_tx,
                        &wall_proto::DownloadEvent {
                            progress: Some(ev.progress),
                            message: (!ev.message.is_empty()).then_some(ev.message),
                            ..wall_proto::DownloadEvent::new(
                                ev_id,
                                wall_proto::dl_status::DOWNLOADING,
                            )
                        },
                    );
                }
                "done" => {
                    if !ev.folder.is_empty() {
                        let folder_path = PathBuf::from(&ev.folder);
                        if folder_path.is_dir() {
                            let mut guard = we_id_to_dir
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            guard.insert(ev_id.to_string(), folder_path);
                        }
                    }
                    info!("steam workshop item {ev_id} downloaded ({})", ev.folder);
                    send_ipc_event(
                        wake_tx,
                        wall_proto::ev::CONFIG_CHANGED,
                        serde_json::to_value(wall_proto::ev::ConfigChanged {
                            library_changed: true,
                        })
                        .unwrap_or(json!({})),
                    );
                    publish_download_event(
                        wake_tx,
                        &wall_proto::DownloadEvent {
                            progress: Some(1.0),
                            path: (!ev.folder.is_empty()).then_some(ev.folder),
                            message: (!ev.message.is_empty()).then_some(ev.message),
                            ..wall_proto::DownloadEvent::new(ev_id, wall_proto::dl_status::DONE)
                        },
                    );
                    terminal_sent = true;
                }
                "error" => {
                    warn!("steam workshop item {ev_id} download error: {}", ev.message);
                    publish_download_event(
                        wake_tx,
                        &wall_proto::DownloadEvent {
                            error: Some(ev.message),
                            ..wall_proto::DownloadEvent::new(ev_id, wall_proto::dl_status::ERROR)
                        },
                    );
                    terminal_sent = true;
                }
                _ => {}
            }
        }
    }

    let status = child.wait();
    if !terminal_sent {
        let msg = match status {
            Ok(s) if s.success() => String::from("Steam download exited without completion event"),
            Ok(s) => format!("skwd-steam exited with {s}"),
            Err(err) => format!("wait for skwd-steam failed: {err}"),
        };
        publish_download_event(
            wake_tx,
            &wall_proto::DownloadEvent {
                error: Some(msg),
                ..wall_proto::DownloadEvent::new(id, wall_proto::dl_status::ERROR)
            },
        );
    }
}

pub(in crate::infrastructure::windows) fn unsubscribe(id: &str) -> Result<(), String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(String::from("missing or invalid workshop id"));
    }
    let Some(helper) = find_helper() else {
        return Err(String::from("skwd-steam.exe helper not found"));
    };
    let mut cmd = Command::new(&helper);
    cmd.args(["unsub", id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = helper.parent() {
        cmd.current_dir(dir);
    }
    let output = cmd.output().map_err(|err| format!("spawn {}: {err}", helper.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(ev) = serde_json::from_str::<HelperEventLine>(trimmed) {
            if ev.status == "unsubscribed" {
                info!("steam workshop item {id} unsubscribed via skwd-steam");
                return Ok(());
            }
            if ev.status == "error" {
                return Err(ev.message);
            }
        }
    }
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("skwd-steam unsub failed with {}", output.status))
    }
}

#[cfg(test)]
#[path = "steam_tests.rs"]
mod tests;
