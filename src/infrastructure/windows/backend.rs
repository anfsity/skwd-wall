use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde_json::{Value, json};

use crate::infrastructure::ipc::IpcMsg;
use crate::infrastructure::runtime::Wake;

use super::apply::{
    StaticFillSpec, apply_static_wallpaper, current_desktop_wallpaper, enumerate_monitors,
    move_to_recycle_bin,
};
use super::metadata::{CachedAnalysis, LastActiveWallpaper, LibraryStore};
use super::scanner::{PendingThumb, read_config_json, scan_library};
use super::sources::{
    RemoteMediaWorkers, download_catalog, handle_preview, is_helper_available, is_steam_running,
    list_catalog, require_source, require_workshop_preview, steam_details, steam_download,
    steam_preview_cache_id, steam_search, steam_unsubscribe, wallhaven_collections,
    wallhaven_download, wallhaven_search,
};
use super::thumbnails::generate_thumbnail_and_analysis;
use super::video::{
    PlaybackPolicy, VideoPlayer, generate_video_thumbnail_and_analysis, playback_status_json,
};
use super::watcher::LibraryWatcher;
use super::we::{
    WeController, build_apply_properties_payload, discover_we, read_properties, scan_workshop,
};

const THUMB_WORKERS: usize = 4;

struct RpcCommand {
    id: u64,
    method: String,
    params: Value,
}

#[derive(Default)]
struct CurrentWallpaper {
    kind: String,
    path: String,
    name: String,
    we_id: String,
    fill: String,
    applied_static_spec: Option<StaticFillSpec>,
}

#[derive(Clone)]
pub struct WindowsBackend {
    cmd_tx: Sender<RpcCommand>,
    next_id: Arc<AtomicU64>,
}

impl WindowsBackend {
    pub fn start(wake_tx: UnboundedSender<Wake>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<RpcCommand>();
        let next_id = Arc::new(AtomicU64::new(2));

        let initial_cmd_tx = cmd_tx.clone();
        let watcher_cmd_tx = cmd_tx.clone();
        std::thread::Builder::new()
            .name("win-backend".into())
            .spawn(move || backend_loop(&cmd_rx, &watcher_cmd_tx, &wake_tx))
            .expect("spawn windows backend thread");

        let _ = initial_cmd_tx.send(RpcCommand {
            id: 1,
            method: String::from("__bootstrap__"),
            params: Value::Null,
        });

        Self { cmd_tx, next_id }
    }

    pub fn call(&self, method: &str, params: Value) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if self
            .cmd_tx
            .send(RpcCommand { id, method: method.to_string(), params })
            .is_err()
        {
            return 0;
        }
        id
    }
}

fn backend_loop(
    cmd_rx: &Receiver<RpcCommand>,
    cmd_tx: &Sender<RpcCommand>,
    wake_tx: &UnboundedSender<Wake>,
) {
    let config = read_config_json();
    let cache_dir = PathBuf::from(skwd_config::cache_dir_of(&config));
    let store = Arc::new(Mutex::new(LibraryStore::load(&cache_dir)));
    let (thumb_tx, thumb_rx) = mpsc::channel::<PendingThumb>();
    let video_player = VideoPlayer::start(wake_tx.clone());
    video_player.update_policy(PlaybackPolicy::from_config(&config));
    let remote_media = RemoteMediaWorkers::start(wake_tx.clone());
    let initial_we = discover_we(&config);
    let mut we_controller = WeController::new(initial_we.exe.clone());
    let mut current = detect_initial_wallpaper(&config);
    let mut path_to_key: HashMap<String, String> = HashMap::new();
    let we_id_to_dir: Arc<Mutex<HashMap<String, PathBuf>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut theme_preview_cache: HashMap<String, Value> = HashMap::new();
    let initial_roots = watched_roots(&config, &initial_we.workshop_dirs);
    let fs_watcher = LibraryWatcher::start(initial_roots, wake_tx.clone());

    let watch_wake = wake_tx.clone();
    let watch_fs = fs_watcher.clone();
    let watch_video = video_player.clone();
    let watch_cmd_tx = cmd_tx.clone();
    std::thread::Builder::new()
        .name("win-config-watch".into())
        .spawn(move || {
            config_watcher_loop(&watch_wake, watch_fs.as_ref(), &watch_video, &watch_cmd_tx);
        })
        .expect("spawn windows config watcher");

    let thumb_rx = Arc::new(Mutex::new(thumb_rx));
    let unsaved_thumbs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for worker_idx in 0..THUMB_WORKERS {
        let rx = Arc::clone(&thumb_rx);
        let thumb_store = Arc::clone(&store);
        let thumb_cache_dir = cache_dir.clone();
        let thumb_wake = wake_tx.clone();
        let unsaved = Arc::clone(&unsaved_thumbs);
        std::thread::Builder::new()
            .name(format!("win-thumb-{worker_idx}"))
            .spawn(move || {
                thumbnail_worker(&rx, &thumb_store, &thumb_cache_dir, &thumb_wake, &unsaved);
            })
            .expect("spawn windows thumbnail worker");
    }

    while let Ok(cmd) = cmd_rx.recv() {
        if cmd.method == "__bootstrap__" {
            let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Connected { list_id: cmd.id }));
            let list_result = handle_wall_list(
                &cache_dir,
                &store,
                &thumb_tx,
                &mut path_to_key,
                &we_id_to_dir,
                &mut we_controller,
                fs_watcher.as_ref(),
            );
            send_ok(wake_tx, cmd.id, list_result);
            restore_wallpaper_on_startup(
                &cache_dir,
                &store,
                &video_player,
                &mut we_controller,
                &we_id_to_dir,
                &mut current,
                wake_tx,
            );
            continue;
        }
        if cmd.method == "__refresh_static_fill__" {
            refresh_static_wallpaper_fill(&cache_dir, &mut current);
            continue;
        }
        if try_dispatch_async_source_rpc(
            &cmd.method,
            &cmd.params,
            cmd.id,
            &cache_dir,
            &remote_media,
            &we_id_to_dir,
            wake_tx,
        ) {
            continue;
        }

        match dispatch_rpc(
            &cmd.method,
            &cmd.params,
            cmd.id,
            &cache_dir,
            &store,
            &thumb_tx,
            fs_watcher.as_ref(),
            &video_player,
            &remote_media,
            &mut we_controller,
            &mut path_to_key,
            &we_id_to_dir,
            &mut theme_preview_cache,
            &mut current,
            wake_tx,
        ) {
            Ok(result) => send_ok(wake_tx, cmd.id, result),
            Err(error) => send_err(wake_tx, cmd.id, error),
        }
    }
}

fn try_dispatch_async_source_rpc(
    method: &str,
    params: &Value,
    request_id: u64,
    cache_dir: &Path,
    remote_media: &RemoteMediaWorkers,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    wake_tx: &UnboundedSender<Wake>,
) -> bool {
    if !matches!(
        method,
        wall_proto::rpc::WALLHAVEN_SEARCH
            | wall_proto::rpc::WALLHAVEN_COLLECTIONS
            | wall_proto::rpc::STEAM_SEARCH
            | wall_proto::rpc::SOURCE_LIST
            | wall_proto::rpc::SOURCE_DETAILS
    ) {
        return false;
    }

    let method = method.to_string();
    let params = params.clone();
    let cache_dir = cache_dir.to_path_buf();
    let workers = remote_media.clone();
    let local_we_ids: HashSet<String> = if method == wall_proto::rpc::STEAM_SEARCH {
        we_id_to_dir
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    } else {
        HashSet::new()
    };
    let wake = wake_tx.clone();

    if let Err(err) = std::thread::Builder::new().name("win-source-rpc".into()).spawn(move || {
        let config = read_config_json();
        let outcome = match method.as_str() {
            wall_proto::rpc::WALLHAVEN_SEARCH => {
                wallhaven_search(&params, &config, &cache_dir, &workers)
            }
            wall_proto::rpc::WALLHAVEN_COLLECTIONS => wallhaven_collections(&config),
            wall_proto::rpc::STEAM_SEARCH => {
                steam_search(&params, &config, &local_we_ids, &cache_dir, &workers)
            }
            wall_proto::rpc::SOURCE_LIST => {
                let source = params.get("source").and_then(Value::as_str).unwrap_or_default();
                list_catalog(source, &params, &config, &cache_dir, &workers)
            }
            wall_proto::rpc::SOURCE_DETAILS => {
                let source = params.get("source").and_then(Value::as_str).unwrap_or_default();
                let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
                if source == wall_proto::sources::Provider::Steam.key() {
                    steam_details(id, &config)
                } else {
                    Err(format!("source.details unsupported for '{source}'"))
                }
            }
            _ => Err(format!("unexpected async source rpc: {method}")),
        };
        match outcome {
            Ok(result) => send_ok(&wake, request_id, result),
            Err(message) => send_err(&wake, request_id, wall_proto::ErrorInfo { code: -1, message }),
        }
    }) {
        send_err(
            wake_tx,
            request_id,
            wall_proto::ErrorInfo { code: -1, message: format!("spawn source rpc thread: {err}") },
        );
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn dispatch_rpc(
    method: &str,
    params: &Value,
    request_id: u64,
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    thumb_tx: &Sender<PendingThumb>,
    fs_watcher: Option<&LibraryWatcher>,
    video_player: &VideoPlayer,
    remote_media: &RemoteMediaWorkers,
    we_controller: &mut WeController,
    path_to_key: &mut HashMap<String, String>,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    theme_preview_cache: &mut HashMap<String, Value>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, wall_proto::ErrorInfo> {
    match method {
        wall_proto::rpc::WALL_LIST => Ok(handle_wall_list(
            cache_dir,
            store,
            thumb_tx,
            path_to_key,
            we_id_to_dir,
            we_controller,
            fs_watcher,
        )),
        wall_proto::rpc::WALL_APPLY => handle_wall_apply(
            params,
            request_id,
            cache_dir,
            store,
            video_player,
            we_controller,
            path_to_key,
            we_id_to_dir,
            current,
            wake_tx,
        ),
        wall_proto::rpc::WALLHAVEN_PREVIEW => {
            let (id, url, refresh) = parse_preview_params(params)?;
            Ok(handle_preview(
                remote_media,
                cache_dir,
                "wallhaven",
                &id,
                &id,
                url,
                refresh,
                |u| require_source("wallhaven", u),
            ))
        }
        wall_proto::rpc::WALLHAVEN_DOWNLOAD => {
            let (id, url, _) = parse_preview_params(params)?;
            let config = read_config_json();
            wallhaven_download(&id, &url, &config, cache_dir, wake_tx)
                .map_err(|message| wall_proto::ErrorInfo { code: -1, message })
        }
        wall_proto::rpc::STEAM_PREVIEW => {
            let (id, url, refresh) = parse_preview_params(params)?;
            let cache_id = steam_preview_cache_id(&id, &url);
            Ok(handle_preview(
                remote_media,
                cache_dir,
                "steam",
                &id,
                &cache_id,
                url,
                refresh,
                require_workshop_preview,
            ))
        }
        wall_proto::rpc::STEAM_DOWNLOAD => {
            let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
            steam_download(id, we_id_to_dir, wake_tx)
                .map_err(|message| wall_proto::ErrorInfo { code: -1, message })
        }
        wall_proto::rpc::SOURCE_PREVIEW => {
            let source = params.get("source").and_then(Value::as_str).unwrap_or_default();
            let (id, url, refresh) = parse_preview_params(params)?;
            if source.is_empty() {
                return Err(wall_proto::ErrorInfo {
                    code: -32602,
                    message: String::from("source.preview requires source"),
                });
            }
            let src_owned = source.to_string();
            Ok(handle_preview(
                remote_media,
                cache_dir,
                source,
                &id,
                &id,
                url,
                refresh,
                move |u| require_source(&src_owned, u),
            ))
        }
        wall_proto::rpc::SOURCE_DOWNLOAD => {
            let source = params.get("source").and_then(Value::as_str).unwrap_or_default();
            let (id, url, _) = parse_preview_params(params)?;
            let track_url = params.get("track_url").and_then(Value::as_str).unwrap_or_default();
            let config = read_config_json();
            download_catalog(source, &id, &url, track_url, &config, wake_tx)
                .map_err(|message| wall_proto::ErrorInfo { code: -1, message })
        }
        wall_proto::rpc::WALL_SET_AUDIO => {
            let mute = params.get("mute").and_then(Value::as_bool);
            let volume = params.get("volume").and_then(Value::as_u64).map(|v| v.min(100) as u32);
            video_player.set_audio(mute, volume);
            if current.kind == wall_proto::kind::WE || we_controller.is_active() {
                if let Some(m) = mute {
                    we_controller.set_muted(m);
                } else if let Some(v) = volume {
                    we_controller.set_muted(v == 0);
                }
            }
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_SET_PAUSED => {
            let paused = params.get("paused").and_then(Value::as_bool).unwrap_or(false);
            if current.kind == wall_proto::kind::WE && we_controller.is_active() {
                we_controller.set_paused(paused);
            } else {
                video_player.set_manual_paused(paused);
            }
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_REMOVE => handle_wall_remove(
            params,
            cache_dir,
            store,
            video_player,
            we_controller,
            path_to_key,
            we_id_to_dir,
            current,
            wake_tx,
        ),
        wall_proto::rpc::WALL_WE_PROPERTIES => handle_we_properties(params, store, we_id_to_dir),
        wall_proto::rpc::WALL_SET_WE_PROPERTY => handle_set_we_property(
            params,
            cache_dir,
            store,
            we_controller,
            we_id_to_dir,
            current,
        ),
        wall_proto::rpc::WALL_RELOAD_WE => {
            handle_reload_we(store, we_controller, we_id_to_dir, current);
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_SET_FAVOURITE => {
            if let Some(key) = params.get("key").and_then(Value::as_str) {
                let fav = params.get("favourite").and_then(Value::as_bool).unwrap_or(false);
                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.set_favourite(key, fav);
                guard.save(cache_dir);
            }
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_SET_HIDDEN => {
            if let Some(key) = params.get(wall_proto::rpc_params::KEY).and_then(Value::as_str) {
                let hidden =
                    params.get(wall_proto::rpc_params::HIDDEN).and_then(Value::as_bool).unwrap_or(false);
                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.set_hidden(key, hidden);
                guard.save(cache_dir);
            }
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_UPDATE_TAGS => {
            if let Some(key) = params.get("key").and_then(Value::as_str) {
                let tags = params
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.set_tags(key, tags);
                guard.save(cache_dir);
            }
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_RESET_THUMBNAIL => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    params
                        .get("we_id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(|id| format!("we:{id}"))
                })
                .unwrap_or_default();
            if !key.is_empty() {
                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = guard.analysis.remove(&key)
                    && !entry.thumb.is_empty()
                {
                    let _ = std::fs::remove_file(&entry.thumb);
                }
                guard.save(cache_dir);
            }
            let _ = handle_wall_list(
                cache_dir,
                store,
                thumb_tx,
                path_to_key,
                we_id_to_dir,
                we_controller,
                fs_watcher,
            );
            Ok(json!({ "scheduled": true }))
        }
        wall_proto::rpc::WALL_OUTPUTS => Ok(outputs_response(current, video_player, we_controller)),
        wall_proto::rpc::WALL_MONITORS => {
            let names: Vec<String> = enumerate_monitors().into_iter().map(|m| m.name).collect();
            Ok(json!({ "monitors": names }))
        }
        wall_proto::rpc::DIAG => Ok(json!({})),
        wall_proto::rpc::STATUS => Ok(status_response(fs_watcher.is_some(), video_player)),
        wall_proto::rpc::PLAYBACK_PROCESSES => Ok(json!({ "processes": [] })),
        wall_proto::rpc::EFFECTS_LIST => Ok(json!({ "effects": [] })),
        wall_proto::rpc::WALL_ACTIVITIES => {
            Ok(json!({ "supported": false, "current": "", "activities": [] }))
        }
        wall_proto::rpc::WALL_WEATHER => Ok(json!({ "enabled": false, "weather": [] })),
        wall_proto::rpc::PLAYLIST_LIST => Ok(json!({ "playlists": [], "assign": [] })),
        wall_proto::rpc::TASK_LIST => Ok(json!({ "tasks": [] })),
        wall_proto::rpc::THEME_BACKENDS => Ok(json!({ "backends": ["skwd-iris"] })),
        wall_proto::rpc::THEME_PREVIEW => Ok(handle_theme_preview(params, theme_preview_cache)),
        wall_proto::rpc::THEME_APPS => Ok(json!({ "apps": [] })),
        wall_proto::rpc::DRAWING_STATUS => {
            Ok(serde_json::to_value(wall_proto::drawing::Status::default()).unwrap_or(json!({})))
        }
        wall_proto::rpc::SUBSCRIBE
        | wall_proto::rpc::PICKER_SESSION_BEGIN
        | wall_proto::rpc::PICKER_SESSION_END
        | wall_proto::rpc::WALL_PREHEAT
        | wall_proto::rpc::WALL_SHELL_PREVIEW
        | wall_proto::rpc::WALL_SHELL_PREVIEW_END
        | wall_proto::rpc::WALL_ROTATION_WAKE
        | wall_proto::rpc::WALL_REFRESH_OVERVIEW_BACKDROP
        | wall_proto::rpc::SCHEDULE_RELOAD
        | wall_proto::rpc::WORKSPACE_RELOAD => Ok(json!({ "ok": true })),
        _ => Err(wall_proto::ErrorInfo {
            code: -32601,
            message: format!("unsupported on Windows yet: {method}"),
        }),
    }
}

fn parse_preview_params(params: &Value) -> Result<(String, String, bool), wall_proto::ErrorInfo> {
    let id = params.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
    let url = params.get("full_url").and_then(Value::as_str).unwrap_or_default().to_string();
    let refresh = params.get("refresh").and_then(Value::as_bool).unwrap_or(false);
    if id.is_empty() || url.is_empty() {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: String::from("missing id or full_url"),
        });
    }
    Ok((id, url, refresh))
}

fn handle_wall_list(
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    thumb_tx: &Sender<PendingThumb>,
    path_to_key: &mut HashMap<String, String>,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    we_controller: &mut WeController,
    fs_watcher: Option<&LibraryWatcher>,
) -> Value {
    let config = read_config_json();
    let we_env = discover_we(&config);
    we_controller.set_exe(we_env.exe.clone());
    let steam_enabled = skwd_config::steam_enabled(&config);

    let (scan, we_scan) = {
        let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let scan = scan_library(&config, cache_dir, &guard);
        let we_scan = (steam_enabled && !we_env.workshop_dirs.is_empty())
            .then(|| scan_workshop(&we_env.workshop_dirs, cache_dir, &guard));
        (scan, we_scan)
    };

    let mut items = scan.items;
    let mut pending_thumbs = scan.pending_thumbs;
    let mut all_roots = scan.roots;
    let mut we_count = 0usize;

    {
        let mut dir_map =
            we_id_to_dir.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        dir_map.clear();
        if let Some(we_output) = we_scan {
            we_count = we_output.items.len();
            items.extend(we_output.items);
            pending_thumbs.extend(we_output.pending_thumbs);
            *dir_map = we_output.id_to_dir;
            for dir in &we_env.workshop_dirs {
                if !all_roots.iter().any(|existing| existing == dir) {
                    all_roots.push(dir.clone());
                }
            }
        }
    }

    if let Some(watcher) = fs_watcher {
        watcher.set_roots(all_roots.clone());
    }
    path_to_key.clear();
    for item in &items {
        if let (Some(path), Some(key)) = (&item.path, &item.key) {
            path_to_key.insert(path.clone(), key.clone());
        }
    }
    info!(
        "windows library scan: roots={:?} -> {} wallpapers ({} static, {} video, {} workshop, {} thumbs queued, we_cli={})",
        all_roots,
        items.len(),
        scan.static_count,
        scan.video_count,
        we_count,
        pending_thumbs.len(),
        if we_controller.is_available() { "available" } else { "missing" }
    );
    for pending in pending_thumbs {
        let _ = thumb_tx.send(pending);
    }
    json!({ "wallpapers": items })
}

#[allow(clippy::too_many_arguments)]
fn handle_wall_remove(
    params: &Value,
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    video_player: &VideoPlayer,
    we_controller: &mut WeController,
    path_to_key: &mut HashMap<String, String>,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, wall_proto::ErrorInfo> {
    let parsed: wall_proto::WallRemoveParams =
        serde_json::from_value(params.clone()).unwrap_or_default();

    if let Some(we_id) = parsed.we_id.filter(|id| !id.is_empty()) {
        if current.kind == wall_proto::kind::WE && current.we_id == we_id {
            we_controller.close_wallpaper();
            current.kind.clear();
            current.path.clear();
            current.name.clear();
            current.we_id.clear();
        }
        let unsubscribed = if parsed.unsubscribe == Some(true) {
            steam_unsubscribe(&we_id)
                .map_err(|message| wall_proto::ErrorInfo { code: -32000, message })?;
            we_id_to_dir
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&we_id);
            true
        } else {
            let item_dir = we_id_to_dir
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&we_id);
            let Some(item_dir) = item_dir else {
                return Err(wall_proto::ErrorInfo {
                    code: -32602,
                    message: format!("unknown Wallpaper Engine workshop id: {we_id}"),
                });
            };
            move_to_recycle_bin(&item_dir)
                .map_err(|message| wall_proto::ErrorInfo { code: -32000, message })?;
            info!("windows workshop wallpaper moved to recycle bin: {}", item_dir.display());
            false
        };
        let key = format!("we:{we_id}");
        remove_store_metadata(store, cache_dir, &key);
        send_event(
            wake_tx,
            wall_proto::ev::REMOVED,
            serde_json::to_value(wall_proto::ev::Removed { key: key.clone() })
                .unwrap_or(json!({})),
        );
        return Ok(serde_json::to_value(wall_proto::WallRemoveResult {
            removed: key,
            unsubscribed,
        })
        .unwrap_or(json!({})));
    }

    let Some(path_str) = parsed.path.filter(|p| !p.is_empty()) else {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: String::from("wall.remove requires a local file path on Windows"),
        });
    };
    // Release any open Media Foundation file handle before sending to the Recycle Bin.
    if current.kind == wall_proto::kind::VIDEO && same_file_path(&current.path, &path_str) {
        video_player.stop();
        current.kind.clear();
        current.path.clear();
        current.name.clear();
        current.we_id.clear();
        current.applied_static_spec = None;
    } else if current.kind == wall_proto::kind::STATIC && same_file_path(&current.path, &path_str) {
        current.applied_static_spec = None;
    }

    let path = Path::new(&path_str);
    move_to_recycle_bin(path)
        .map_err(|message| wall_proto::ErrorInfo { code: -32000, message })?;

    let key = path_to_key.remove(&path_str).unwrap_or_else(|| {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        format!("static:{name}")
    });
    remove_store_metadata(store, cache_dir, &key);
    info!("windows wallpaper moved to recycle bin: {path_str}");
    send_event(
        wake_tx,
        wall_proto::ev::REMOVED,
        serde_json::to_value(wall_proto::ev::Removed { key: key.clone() }).unwrap_or(json!({})),
    );
    Ok(serde_json::to_value(wall_proto::WallRemoveResult {
        removed: key,
        unsubscribed: false,
    })
    .unwrap_or(json!({})))
}

fn remove_store_metadata(store: &Arc<Mutex<LibraryStore>>, cache_dir: &Path, key: &str) {
    let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.favourites.remove(key);
    guard.hidden.remove(key);
    guard.tags.remove(key);
    if let Some(we_id) = key.strip_prefix("we:") {
        guard.reset_we_properties(we_id);
    }
    guard.clear_last_active_if_key(key);
    if let Some(entry) = guard.analysis.remove(key)
        && !entry.thumb.is_empty()
    {
        let _ = std::fs::remove_file(&entry.thumb);
    }
    guard.save(cache_dir);
}

#[allow(clippy::too_many_arguments)]
fn handle_wall_apply(
    params: &Value,
    request_id: u64,
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    video_player: &VideoPlayer,
    we_controller: &mut WeController,
    path_to_key: &HashMap<String, String>,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, wall_proto::ErrorInfo> {
    let kind = params.get("type").and_then(Value::as_str).unwrap_or(wall_proto::kind::STATIC);
    if kind != wall_proto::kind::STATIC
        && kind != wall_proto::kind::VIDEO
        && kind != wall_proto::kind::WE
    {
        return Err(wall_proto::ErrorInfo {
            code: -32000,
            message: format!("wallpaper type '{kind}' is not implemented on Windows yet"),
        });
    }

    let config = read_config_json();
    let fill_spec = read_static_fill_spec(&config, params);
    let apply_token = params
        .get("apply_token")
        .and_then(Value::as_str)
        .map(str::to_string);

    if kind == wall_proto::kind::WE {
        return apply_we_wallpaper(
            params,
            request_id,
            &config,
            fill_spec.global_mode,
            apply_token,
            cache_dir,
            store,
            video_player,
            we_controller,
            we_id_to_dir,
            current,
            wake_tx,
        );
    }

    let path_str = params.get("path").and_then(Value::as_str).unwrap_or_default();
    if path_str.is_empty() {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: String::from("wall.apply requires a non-empty path"),
        });
    }

    let source_path = Path::new(path_str);

    if kind == wall_proto::kind::VIDEO {
        we_controller.close_wallpaper();
        let mute = params
            .get("mute")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| skwd_config::wallpaper_mute(&config));
        let volume = params
            .get("volume")
            .and_then(Value::as_u64)
            .map_or_else(|| skwd_config::wallpaper_volume(&config), |v| v.min(100) as u32);
        let policy = PlaybackPolicy::from_config(&config);

        match video_player.play(
            source_path.to_path_buf(),
            fill_spec.global_mode.clone(),
            fill_spec.fill_modes.clone(),
            &fill_spec.global_color,
            mute,
            volume,
            policy,
        ) {
            Ok(()) => {
                info!(
                    "windows video wallpaper applied: {} (fill={}, overrides={:?}, mute={mute}, vol={volume})",
                    source_path.display(),
                    fill_spec.global_mode,
                    fill_spec.fill_modes
                );
                let name = source_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| path_to_key.get(path_str).cloned())
                    .unwrap_or_else(|| format!("video:{name}"));
                {
                    let mut guard =
                        store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.record_apply(&key);
                    guard.set_last_active(LastActiveWallpaper {
                        kind: wall_proto::kind::VIDEO.to_string(),
                        key: key.clone(),
                        path: path_str.to_string(),
                        we_id: String::new(),
                        name: name.clone(),
                    });
                    guard.save(cache_dir);
                }
                current.kind = wall_proto::kind::VIDEO.to_string();
                current.path = path_str.to_string();
                current.name.clone_from(&name);
                current.we_id.clear();
                current.fill = fill_spec.global_mode;
                current.applied_static_spec = None;

                emit_apply_success(
                    wake_tx,
                    request_id,
                    key,
                    wall_proto::kind::VIDEO,
                    path_str,
                    None,
                    name,
                    Some(mute),
                    Some(u64::from(volume)),
                    apply_token,
                );
                Ok(json!({ "ok": true }))
            }
            Err(err) => {
                warn!("windows video wallpaper apply failed: {err}");
                emit_apply_failure(wake_tx, request_id, &err, apply_token);
                Err(wall_proto::ErrorInfo { code: -32000, message: err })
            }
        }
    } else {
        let name = source_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let key = params
            .get("key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| path_to_key.get(path_str).cloned())
            .unwrap_or_else(|| format!("static:{name}"));

        // Deduplicate back-to-back per-monitor re-apply calls with the exact same static spec.
        if current.kind == wall_proto::kind::STATIC
            && same_file_path(&current.path, path_str)
            && current.applied_static_spec.as_ref() == Some(&fill_spec)
        {
            emit_apply_success(
                wake_tx,
                request_id,
                key,
                wall_proto::kind::STATIC,
                path_str,
                None,
                name,
                None,
                None,
                apply_token,
            );
            return Ok(json!({ "ok": true }));
        }

        // Tear down any active video or Wallpaper Engine host first so static wallpaper shows through.
        video_player.stop();
        we_controller.close_wallpaper();
        match apply_static_wallpaper(source_path, &fill_spec, cache_dir) {
            Ok(applied_path) => {
                info!(
                    "windows wallpaper applied: {} (fill={}, overrides={:?})",
                    applied_path.display(),
                    fill_spec.global_mode,
                    fill_spec.fill_modes
                );
                {
                    let mut guard =
                        store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.record_apply(&key);
                    guard.set_last_active(LastActiveWallpaper {
                        kind: wall_proto::kind::STATIC.to_string(),
                        key: key.clone(),
                        path: path_str.to_string(),
                        we_id: String::new(),
                        name: name.clone(),
                    });
                    guard.save(cache_dir);
                }
                current.kind = wall_proto::kind::STATIC.to_string();
                current.path = path_str.to_string();
                current.name.clone_from(&name);
                current.we_id.clear();
                current.fill.clone_from(&fill_spec.global_mode);
                current.applied_static_spec = Some(fill_spec);

                emit_apply_success(
                    wake_tx,
                    request_id,
                    key,
                    wall_proto::kind::STATIC,
                    path_str,
                    None,
                    name,
                    None,
                    None,
                    apply_token,
                );
                Ok(json!({ "ok": true }))
            }
            Err(err) => {
                warn!("windows wallpaper apply failed: {err}");
                emit_apply_failure(wake_tx, request_id, &err, apply_token);
                Err(wall_proto::ErrorInfo { code: -32000, message: err })
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_we_wallpaper(
    params: &Value,
    request_id: u64,
    config: &Value,
    fill_mode: String,
    apply_token: Option<String>,
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    video_player: &VideoPlayer,
    we_controller: &mut WeController,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, wall_proto::ErrorInfo> {
    let we_id = params.get("we_id").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    if we_id.is_empty() {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: String::from("wall.apply for type 'we' requires a non-empty we_id"),
        });
    }
    let project_dir = resolve_we_project_dir(config, we_id, we_id_to_dir);
    let Some(project_dir) = project_dir else {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: format!("unknown Wallpaper Engine workshop id: {we_id}"),
        });
    };
    let project_dir = project_dir.as_path();
    if !we_controller.is_available() {
        we_controller.set_exe(discover_we(config).exe);
    }
    // Settings placement/background updates re-invoke wall.apply with no_transition=true;
    // Wallpaper Engine manages its own scaling internally, so avoid redundantly reloading it.
    if params.get("no_transition").and_then(Value::as_bool) == Some(true)
        && current.kind == wall_proto::kind::WE
        && current.we_id == we_id
        && we_controller.is_active()
    {
        return Ok(json!({ "ok": true }));
    }

    let project_json = project_dir.join("project.json");
    let monitors = enumerate_monitors();
    let explicit_monitor = params
        .get("output")
        .and_then(Value::as_str)
        .filter(|out| !out.is_empty())
        .and_then(|out| monitors.iter().position(|m| m.name.eq_ignore_ascii_case(out)));

    // Tear down native video player before Wallpaper Engine draws behind WorkerW.
    video_player.stop();

    match we_controller.open_wallpaper(&project_json, monitors.len(), explicit_monitor) {
        Ok(()) => {
            let mute = params
                .get("mute")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| skwd_config::wallpaper_mute(config));
            let volume = params
                .get("volume")
                .and_then(Value::as_u64)
                .map_or_else(|| skwd_config::wallpaper_volume(config), |v| v.min(100) as u32);
            we_controller.set_muted(mute || volume == 0);
            restore_saved_we_properties(we_id, project_dir, store, we_controller);

            let title = paper_control::we_project::read(project_dir)
                .ok()
                .and_then(|doc| {
                    doc.get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| we_id.to_string());
            let key = format!("we:{we_id}");
            let path_str = project_json.to_string_lossy().into_owned();
            {
                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.record_apply(&key);
                guard.set_last_active(LastActiveWallpaper {
                    kind: wall_proto::kind::WE.to_string(),
                    key: key.clone(),
                    path: path_str.clone(),
                    we_id: we_id.to_string(),
                    name: title.clone(),
                });
                guard.save(cache_dir);
            }
            current.kind = wall_proto::kind::WE.to_string();
            current.path.clone_from(&path_str);
            current.name.clone_from(&title);
            current.we_id = we_id.to_string();
            current.fill = fill_mode;
            current.applied_static_spec = None;

            emit_apply_success(
                wake_tx,
                request_id,
                key,
                wall_proto::kind::WE,
                &path_str,
                Some(we_id),
                title,
                Some(mute),
                Some(u64::from(volume)),
                apply_token,
            );
            Ok(json!({ "ok": true }))
        }
        Err(err) => {
            warn!("wallpaper engine apply failed for {we_id}: {err}");
            emit_apply_failure(wake_tx, request_id, &err, apply_token);
            Err(wall_proto::ErrorInfo { code: -32000, message: err })
        }
    }
}

fn resolve_we_project_dir(
    config: &Value,
    we_id: &str,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
) -> Option<PathBuf> {
    if let Some(dir) = we_id_to_dir
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(we_id)
        .cloned()
        && dir.join("project.json").is_file()
    {
        return Some(dir);
    }
    if we_id.is_empty() || !we_id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let we_env = discover_we(config);
    for root in we_env.workshop_dirs {
        let candidate = root.join(we_id);
        if candidate.join("project.json").is_file() {
            we_id_to_dir
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(we_id.to_string(), candidate.clone());
            return Some(candidate);
        }
    }
    None
}

fn restore_saved_we_properties(
    we_id: &str,
    project_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    we_controller: &mut WeController,
) {
    let saved = {
        let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.we_properties.get(we_id).cloned()
    };
    let Some(overrides) = saved.filter(|map| !map.is_empty()) else {
        return;
    };
    match build_apply_properties_payload(project_dir, &overrides, false) {
        Ok(payload) => {
            if let Err(err) = we_controller.apply_properties(&payload) {
                warn!("wallpaper engine restore properties failed for {we_id}: {err}");
            }
        }
        Err(err) => warn!("wallpaper engine build properties payload failed for {we_id}: {err}"),
    }
}

fn handle_we_properties(
    params: &Value,
    store: &Arc<Mutex<LibraryStore>>,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
) -> Result<Value, wall_proto::ErrorInfo> {
    let we_id = params.get("we_id").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    if we_id.is_empty() {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: String::from("wall.we_properties requires we_id"),
        });
    }
    let config = read_config_json();
    let Some(project_dir) = resolve_we_project_dir(&config, we_id, we_id_to_dir) else {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: format!("unknown Wallpaper Engine workshop id: {we_id}"),
        });
    };
    let overrides = {
        let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.we_properties.get(we_id).cloned()
    };
    let properties = read_properties(&project_dir, overrides.as_ref())
        .map_err(|message| wall_proto::ErrorInfo { code: -32000, message })?;
    Ok(json!({
        "we_id": we_id,
        "fps": Value::Null,
        "global_fps": 60,
        "properties": properties,
    }))
}

fn handle_set_we_property(
    params: &Value,
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    we_controller: &mut WeController,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    current: &CurrentWallpaper,
) -> Result<Value, wall_proto::ErrorInfo> {
    let we_id = params.get("we_id").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    if we_id.is_empty() {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: String::from("wall.set_we_property requires we_id"),
        });
    }
    let config = read_config_json();
    let Some(project_dir) = resolve_we_project_dir(&config, we_id, we_id_to_dir) else {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: format!("unknown Wallpaper Engine workshop id: {we_id}"),
        });
    };

    let is_active_we =
        current.kind == wall_proto::kind::WE && current.we_id == we_id && we_controller.is_active();

    if params.get("reset").and_then(Value::as_bool) == Some(true) {
        {
            let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.reset_we_properties(we_id);
            guard.save(cache_dir);
        }
        if is_active_we
            && let Ok(payload) = build_apply_properties_payload(&project_dir, &HashMap::new(), true)
            && payload.as_object().is_some_and(|map| !map.is_empty())
            && let Err(err) = we_controller.apply_properties(&payload)
        {
            warn!("wallpaper engine reset properties failed for {we_id}: {err}");
        }
    } else if let Some(name) = params.get("name").and_then(Value::as_str)
        && let Some(val) = params.get("value")
    {
        {
            let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.set_we_property(we_id, name, val.clone());
            guard.save(cache_dir);
        }
        if is_active_we {
            let mut single = serde_json::Map::new();
            single.insert(name.to_string(), val.clone());
            if let Err(err) = we_controller.apply_properties(&Value::Object(single)) {
                warn!("wallpaper engine apply property '{name}' failed for {we_id}: {err}");
            }
        }
    }

    handle_we_properties(params, store, we_id_to_dir)
}

fn handle_reload_we(
    store: &Arc<Mutex<LibraryStore>>,
    we_controller: &mut WeController,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    current: &CurrentWallpaper,
) {
    if current.kind != wall_proto::kind::WE || current.we_id.is_empty() {
        return;
    }
    let config = read_config_json();
    let Some(project_dir) = resolve_we_project_dir(&config, &current.we_id, we_id_to_dir) else {
        return;
    };
    if !we_controller.is_available() {
        we_controller.set_exe(discover_we(&config).exe);
    }
    let project_json = project_dir.join("project.json");
    let monitors = enumerate_monitors();
    if let Err(err) = we_controller.open_wallpaper(&project_json, monitors.len(), None) {
        warn!("wallpaper engine reload failed for {}: {err}", current.we_id);
        return;
    }
    restore_saved_we_properties(&current.we_id, &project_dir, store, we_controller);
}

#[allow(clippy::too_many_arguments)]
fn emit_apply_success(
    wake_tx: &UnboundedSender<Wake>,
    request_id: u64,
    key: String,
    kind: &str,
    path_str: &str,
    we_id: Option<&str>,
    name: String,
    mute: Option<bool>,
    volume: Option<u64>,
    apply_token: Option<String>,
) {
    let applied_event = wall_proto::ev::Applied {
        key,
        kind: kind.to_string(),
        random: false,
        path: Some(path_str.to_string()),
        we_id: we_id.map(str::to_string),
        name: Some(name),
        mute,
        volume,
    };
    send_event(
        wake_tx,
        wall_proto::ev::APPLIED,
        serde_json::to_value(applied_event).unwrap_or(json!({})),
    );
    let result_event = wall_proto::ev::ApplyResult {
        request_id,
        ok: true,
        output: String::from("DISPLAY1"),
        error_kind: None,
        detail: None,
        activity: None,
        apply_token,
        visible: Some(true),
    };
    send_event(
        wake_tx,
        wall_proto::ev::APPLY_RESULT,
        serde_json::to_value(result_event).unwrap_or(json!({})),
    );
}

fn emit_apply_failure(
    wake_tx: &UnboundedSender<Wake>,
    request_id: u64,
    err: &str,
    apply_token: Option<String>,
) {
    let result_event = wall_proto::ev::ApplyResult {
        request_id,
        ok: false,
        output: String::from("DISPLAY1"),
        error_kind: Some(String::from("apply_failed")),
        detail: Some(err.to_string()),
        activity: None,
        apply_token,
        visible: Some(false),
    };
    send_event(
        wake_tx,
        wall_proto::ev::APPLY_RESULT,
        serde_json::to_value(result_event).unwrap_or(json!({})),
    );
}

fn outputs_response(
    current: &CurrentWallpaper,
    video_player: &VideoPlayer,
    we_controller: &WeController,
) -> Value {
    let config = read_config_json();
    let global_fill = skwd_config::str_at(&config, skwd_config::keys::display::FILL_MODE, "fill");
    let fill_modes = read_fill_modes(&config);
    let snap = video_player.snapshot();
    let is_video = snap.active && current.kind == wall_proto::kind::VIDEO;
    let is_we = current.kind == wall_proto::kind::WE && we_controller.is_active();
    let we_muted = we_controller.is_muted();
    let we_paused = we_controller.is_paused();
    let we_volume = if we_muted { 0 } else { skwd_config::wallpaper_volume(&config) };
    let outputs: Vec<wall_proto::OutputStatus> = enumerate_monitors()
        .into_iter()
        .map(|mon| {
            let effective_fill = fill_modes
                .get(&mon.name)
                .filter(|v| !v.is_empty())
                .cloned()
                .unwrap_or_else(|| global_fill.clone());
            wall_proto::OutputStatus {
                name: mon.name.clone(),
                monitor: mon.label,
                target: mon.name,
                connected: true,
                width: mon.width,
                height: mon.height,
                logical_width: mon.width,
                logical_height: mon.height,
                current: current.name.clone(),
                kind: if current.path.is_empty() {
                    String::new()
                } else if is_we {
                    wall_proto::kind::WE.to_string()
                } else if is_video {
                    wall_proto::kind::VIDEO.to_string()
                } else {
                    wall_proto::kind::STATIC.to_string()
                },
                path: current.path.clone(),
                we_id: if is_we { current.we_id.clone() } else { String::new() },
                mute: if is_video {
                    snap.mute
                } else if is_we {
                    we_muted
                } else {
                    true
                },
                volume: if is_video {
                    snap.volume
                } else if is_we {
                    we_volume
                } else {
                    0
                },
                fill: effective_fill,
                audio_shared: is_video || is_we,
                paused: (is_video && snap.is_paused()) || (is_we && we_paused),
                manual_paused: (is_video && snap.manual_paused) || (is_we && we_paused),
            }
        })
        .collect();
    json!({ "outputs": outputs })
}

fn status_response(watching: bool, video_player: &VideoPlayer) -> Value {
    let config = read_config_json();
    let we_env = discover_we(&config);
    let roots: Vec<wall_proto::LibraryWatchRootStatus> =
        watched_roots(&config, &we_env.workshop_dirs)
            .into_iter()
            .map(|path| wall_proto::LibraryWatchRootStatus {
                path: path.to_string_lossy().into_owned(),
                mode: if watching { String::from("native") } else { String::from("disabled") },
                ..wall_proto::LibraryWatchRootStatus::default()
            })
            .collect();
    let library_watch = wall_proto::LibraryWatchStatus {
        ok: watching,
        degraded: false,
        mode: if watching { String::from("native") } else { String::from("disabled") },
        detail: String::new(),
        roots,
        ..wall_proto::LibraryWatchStatus::default()
    };
    let playback = playback_status_json(&video_player.snapshot());
    let steam_helper_available = is_helper_available();
    let steam_client_available = steam_helper_available && is_steam_running();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": {
            "name": wall_proto::PROTOCOL_NAME,
            "version": wall_proto::PROTOCOL_VERSION,
        },
        "capabilities": [],
        "playback": playback,
        "steam_helper_available": steam_helper_available,
        "steam_client_available": steam_client_available,
        "library_watch": library_watch,
    })
}

fn thumbnail_worker(
    rx: &Arc<Mutex<Receiver<PendingThumb>>>,
    store: &Arc<Mutex<LibraryStore>>,
    cache_dir: &Path,
    wake_tx: &UnboundedSender<Wake>,
    unsaved: &std::sync::atomic::AtomicUsize,
) {
    loop {
        let next = {
            let receiver = rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match receiver.try_recv() {
                Ok(job) => Ok(job),
                Err(mpsc::TryRecvError::Empty) => {
                    if unsaved.swap(0, Ordering::AcqRel) > 0 {
                        let guard =
                            store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.save(cache_dir);
                    }
                    receiver.recv()
                }
                Err(mpsc::TryRecvError::Disconnected) => Err(mpsc::RecvError),
            }
        };
        let Ok(job) = next else {
            break;
        };

        let result = if job.is_video {
            generate_video_thumbnail_and_analysis(&job.source, &job.dest)
                .map(|res| (res.analysis, res.duration_ms))
        } else {
            generate_thumbnail_and_analysis(&job.source, &job.dest)
                .map(|analysis| (analysis, 0))
        };

        match result {
            Ok((analysis, duration_ms)) => {
                let thumb_str = job.dest.to_string_lossy().into_owned();
                {
                    let mut guard =
                        store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.analysis.insert(
                        job.key.clone(),
                        CachedAnalysis {
                            mtime: job.mtime,
                            filesize: job.filesize,
                            width: analysis.width,
                            height: analysis.height,
                            duration_ms,
                            hue: analysis.hue,
                            sat: analysis.sat,
                            richness: analysis.richness,
                            thumb: thumb_str.clone(),
                        },
                    );
                    if unsaved.fetch_add(1, Ordering::AcqRel) + 1 >= 16 {
                        unsaved.store(0, Ordering::Release);
                        guard.save(cache_dir);
                    }
                }
                let event = wall_proto::ev::ThumbnailUpdated {
                    key: job.key,
                    thumb: Some(thumb_str),
                    generated: Some(true),
                };
                send_event(
                    wake_tx,
                    wall_proto::ev::THUMBNAIL_UPDATED,
                    serde_json::to_value(event).unwrap_or(json!({})),
                );
            }
            Err(err) => {
                warn!("windows thumbnail generation failed for {}: {err}", job.source.display());
            }
        }
    }
    if unsaved.swap(0, Ordering::AcqRel) > 0 {
        let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.save(cache_dir);
    }
}

fn send_ok(wake_tx: &UnboundedSender<Wake>, id: u64, result: Value) {
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Response {
        id,
        result: Some(result),
        error: None,
    }));
}

fn send_err(wake_tx: &UnboundedSender<Wake>, id: u64, error: wall_proto::ErrorInfo) {
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Response {
        id,
        result: None,
        error: Some(error),
    }));
}

fn send_event(wake_tx: &UnboundedSender<Wake>, name: &str, data: Value) {
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Event {
        name: name.to_string(),
        data,
    }));
}

fn handle_theme_preview(params: &Value, cache: &mut HashMap<String, Value>) -> Value {
    let image_path = params.get("image").and_then(Value::as_str).unwrap_or_default();
    let config = read_config_json();
    let dark = skwd_config::theme_mode(&config) != "light";
    let cache_key = format!("{image_path}|{}", if dark { "dark" } else { "light" });
    if let Some(cached) = cache.get(&cache_key) {
        return cached.clone();
    }
    let result = compute_theme_preview(Path::new(image_path), dark)
        .unwrap_or_else(|| json!({ "colors": [] }));
    if cache.len() >= 256 {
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

fn config_watcher_loop(
    wake_tx: &UnboundedSender<Wake>,
    fs_watcher: Option<&LibraryWatcher>,
    video_player: &VideoPlayer,
    cmd_tx: &Sender<RpcCommand>,
) {
    let path = skwd_config::config_path();
    let mut last_stamp = file_stamp(&path);
    let initial = read_config_json();
    let mut last_folders = skwd_config::library_folders(&initial);
    let mut last_excluded = skwd_config::excluded_folders(&initial);
    let mut last_steam = steam_config_fingerprint(&initial);
    let mut last_fill_spec = read_static_fill_spec(&initial, &Value::Null);
    let initial_we = discover_we(&initial);
    let mut last_we_exe = initial_we.exe;
    let mut last_we_workshop_dirs = initial_we.workshop_dirs;
    let mut last_steam_running = is_steam_running();
    let mut poll_tick = 0u32;

    loop {
        std::thread::sleep(Duration::from_millis(300));
        if wake_tx.is_closed() {
            break;
        }
        poll_tick = poll_tick.wrapping_add(1);
        let stamp = file_stamp(&path);
        if stamp == last_stamp {
            if last_steam.0 && poll_tick.is_multiple_of(7) {
                let steam_running = is_steam_running();
                let should_probe_we = (steam_running && !last_steam_running)
                    || last_we_exe.is_none()
                    || last_we_workshop_dirs.is_empty();
                last_steam_running = steam_running;
                if should_probe_we {
                    let current = read_config_json();
                    let we_env = discover_we(&current);
                    if we_env.exe != last_we_exe || we_env.workshop_dirs != last_we_workshop_dirs {
                        last_we_exe = we_env.exe;
                        last_we_workshop_dirs.clone_from(&we_env.workshop_dirs);
                        if let Some(watcher) = fs_watcher {
                            watcher.set_roots(watched_roots(&current, &we_env.workshop_dirs));
                        }
                        info!("windows detected updated Steam / Wallpaper Engine paths");
                        let event = wall_proto::ev::ConfigChanged { library_changed: true };
                        send_event(
                            wake_tx,
                            wall_proto::ev::CONFIG_CHANGED,
                            serde_json::to_value(event).unwrap_or(json!({})),
                        );
                    }
                }
            }
            continue;
        }
        last_stamp = stamp;
        let current = read_config_json();
        video_player.update_policy(PlaybackPolicy::from_config(&current));
        let fill_spec = read_static_fill_spec(&current, &Value::Null);
        if fill_spec != last_fill_spec {
            video_player.set_fill(
                fill_spec.global_mode.clone(),
                fill_spec.fill_modes.clone(),
                &fill_spec.global_color,
            );
            let _ = cmd_tx.send(RpcCommand {
                id: 0,
                method: String::from("__refresh_static_fill__"),
                params: Value::Null,
            });
            last_fill_spec = fill_spec;
        }
        let folders = skwd_config::library_folders(&current);
        let excluded = skwd_config::excluded_folders(&current);
        let steam = steam_config_fingerprint(&current);
        let library_changed =
            folders != last_folders || excluded != last_excluded || steam != last_steam;
        if library_changed {
            let we_env = discover_we(&current);
            last_we_exe = we_env.exe;
            last_we_workshop_dirs.clone_from(&we_env.workshop_dirs);
            if let Some(watcher) = fs_watcher {
                watcher.set_roots(watched_roots(&current, &we_env.workshop_dirs));
            }
        }
        last_folders = folders;
        last_excluded = excluded;
        last_steam = steam;
        info!("windows config changed (library_changed={library_changed})");
        let event = wall_proto::ev::ConfigChanged { library_changed };
        send_event(
            wake_tx,
            wall_proto::ev::CONFIG_CHANGED,
            serde_json::to_value(event).unwrap_or(json!({})),
        );
    }
}

fn refresh_static_wallpaper_fill(cache_dir: &Path, current: &mut CurrentWallpaper) {
    if current.kind != wall_proto::kind::STATIC || current.path.is_empty() {
        return;
    }
    let config = read_config_json();
    let spec = read_static_fill_spec(&config, &Value::Null);
    if current.applied_static_spec.as_ref() == Some(&spec) {
        return;
    }
    let source = Path::new(&current.path);
    match apply_static_wallpaper(source, &spec, cache_dir) {
        Ok(_) => {
            info!(
                "windows static wallpaper fill refreshed: {} (fill={}, overrides={:?})",
                source.display(),
                spec.global_mode,
                spec.fill_modes
            );
            current.fill.clone_from(&spec.global_mode);
            current.applied_static_spec = Some(spec);
        }
        Err(err) => warn!("windows static wallpaper fill refresh failed: {err}"),
    }
}

fn steam_config_fingerprint(config: &Value) -> (bool, String, String, String) {
    (
        skwd_config::steam_enabled(config),
        skwd_config::str_at(config, skwd_config::keys::paths::STEAM, ""),
        skwd_config::str_at(config, skwd_config::keys::paths::STEAM_WORKSHOP, ""),
        skwd_config::str_at(config, skwd_config::keys::windows::WALLPAPER_ENGINE_EXE, ""),
    )
}

fn watched_roots(config: &Value, workshop_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = skwd_config::library_folders(config)
        .into_iter()
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    if skwd_config::steam_enabled(config) {
        for dir in workshop_dirs {
            if !roots.iter().any(|existing| existing == dir) {
                roots.push(dir.clone());
            }
        }
    }
    roots
}

fn restore_wallpaper_on_startup(
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    video_player: &VideoPlayer,
    we_controller: &mut WeController,
    we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) {
    if std::env::var_os("SKWD_WALL_AUTO_EXIT_MS").is_some() {
        return;
    }
    let config = read_config_json();
    if !skwd_config::bool_true_unless_false(&config, skwd_config::keys::system::RESTORE_ON_STARTUP)
    {
        return;
    }
    let last = {
        let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.last_active.clone()
    };
    let Some(last) = last else {
        return;
    };
    let fill_spec = read_static_fill_spec(&config, &Value::Null);

    match last.kind.as_str() {
        wall_proto::kind::VIDEO => {
            let source = Path::new(&last.path);
            if !source.is_file() {
                return;
            }
            let mute = skwd_config::wallpaper_mute(&config);
            let volume = skwd_config::wallpaper_volume(&config);
            let policy = PlaybackPolicy::from_config(&config);
            we_controller.close_wallpaper();
            match video_player.play(
                source.to_path_buf(),
                fill_spec.global_mode.clone(),
                fill_spec.fill_modes,
                &fill_spec.global_color,
                mute,
                volume,
                policy,
            ) {
                Ok(()) => {
                    info!("restored windows video wallpaper on startup: {}", source.display());
                    current.kind = wall_proto::kind::VIDEO.to_string();
                    current.path.clone_from(&last.path);
                    current.name.clone_from(&last.name);
                    current.we_id.clear();
                    current.fill = fill_spec.global_mode;
                    current.applied_static_spec = None;
                    let key = if last.key.is_empty() {
                        format!("video:{}", last.name)
                    } else {
                        last.key
                    };
                    send_event(
                        wake_tx,
                        wall_proto::ev::APPLIED,
                        serde_json::to_value(wall_proto::ev::Applied {
                            key,
                            kind: wall_proto::kind::VIDEO.to_string(),
                            random: false,
                            path: Some(last.path),
                            we_id: None,
                            name: Some(last.name),
                            mute: Some(mute),
                            volume: Some(u64::from(volume)),
                        })
                        .unwrap_or(json!({})),
                    );
                }
                Err(err) => warn!("restore video wallpaper on startup failed: {err}"),
            }
        }
        wall_proto::kind::WE => {
            if last.we_id.is_empty() {
                return;
            }
            if !we_controller.is_available() {
                we_controller.set_exe(discover_we(&config).exe);
            }
            if !we_controller.is_available() {
                return;
            }
            let Some(project_dir) = resolve_we_project_dir(&config, &last.we_id, we_id_to_dir)
            else {
                return;
            };
            let project_json = project_dir.join("project.json");
            let monitors = enumerate_monitors();
            video_player.stop();
            match we_controller.open_wallpaper(&project_json, monitors.len(), None) {
                Ok(()) => {
                    let mute = skwd_config::wallpaper_mute(&config);
                    let volume = skwd_config::wallpaper_volume(&config);
                    we_controller.set_muted(mute || volume == 0);
                    restore_saved_we_properties(&last.we_id, &project_dir, store, we_controller);
                    info!("restored Wallpaper Engine wallpaper on startup: {}", last.we_id);
                    let path_str = project_json.to_string_lossy().into_owned();
                    current.kind = wall_proto::kind::WE.to_string();
                    current.path.clone_from(&path_str);
                    current.name.clone_from(&last.name);
                    current.we_id.clone_from(&last.we_id);
                    current.fill = fill_spec.global_mode;
                    current.applied_static_spec = None;
                    let key = if last.key.is_empty() {
                        format!("we:{}", last.we_id)
                    } else {
                        last.key
                    };
                    send_event(
                        wake_tx,
                        wall_proto::ev::APPLIED,
                        serde_json::to_value(wall_proto::ev::Applied {
                            key,
                            kind: wall_proto::kind::WE.to_string(),
                            random: false,
                            path: Some(path_str),
                            we_id: Some(last.we_id),
                            name: Some(last.name),
                            mute: Some(mute),
                            volume: Some(u64::from(volume)),
                        })
                        .unwrap_or(json!({})),
                    );
                }
                Err(err) => warn!("restore Wallpaper Engine wallpaper on startup failed: {err}"),
            }
        }
        wall_proto::kind::STATIC => {
            let source = Path::new(&last.path);
            if !source.is_file() {
                return;
            }
            let already_matches = !current.path.is_empty()
                && same_file_path(&current.path, &last.path)
                && !fill_spec.needs_per_monitor_compositing(&enumerate_monitors());
            if already_matches {
                current.fill.clone_from(&fill_spec.global_mode);
                current.applied_static_spec = Some(fill_spec);
                return;
            }
            match apply_static_wallpaper(source, &fill_spec, cache_dir) {
                Ok(_) => {
                    info!("restored windows static wallpaper on startup: {}", source.display());
                    current.kind = wall_proto::kind::STATIC.to_string();
                    current.path = last.path;
                    current.name = last.name;
                    current.we_id.clear();
                    current.fill.clone_from(&fill_spec.global_mode);
                    current.applied_static_spec = Some(fill_spec);
                }
                Err(err) => warn!("restore static wallpaper on startup failed: {err}"),
            }
        }
        _ => {}
    }
}

fn detect_initial_wallpaper(config: &Value) -> CurrentWallpaper {
    let default_fill =
        skwd_config::str_at(config, skwd_config::keys::display::FILL_MODE, "fill");
    let Some((path, pos_fill)) = current_desktop_wallpaper() else {
        return CurrentWallpaper { fill: default_fill, ..CurrentWallpaper::default() };
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let path_str = path.to_string_lossy().into_owned();
    info!("detected initial windows static wallpaper: {path_str} (fill={pos_fill})");
    CurrentWallpaper {
        kind: wall_proto::kind::STATIC.to_string(),
        path: path_str,
        name,
        we_id: String::new(),
        fill: pos_fill,
        applied_static_spec: None,
    }
}

fn read_static_fill_spec(config: &Value, params: &Value) -> StaticFillSpec {
    let mut global_mode =
        skwd_config::str_at(config, skwd_config::keys::display::FILL_MODE, "fill");
    let mut fill_modes = read_fill_modes(config);
    if let Some(explicit) = params.get("fill").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        if let Some(output) = params.get("output").and_then(Value::as_str).filter(|v| !v.is_empty())
        {
            fill_modes.insert(output.to_string(), explicit.to_string());
        } else {
            global_mode = explicit.to_string();
        }
    }
    let global_color =
        skwd_config::str_at(config, skwd_config::keys::display::FILL_COLOR, "#000000");
    let background_colors = read_background_colors(config);
    StaticFillSpec { global_mode, fill_modes, global_color, background_colors }
}

fn read_background_colors(config: &Value) -> HashMap<String, String> {
    let Some(colors) = skwd_config::get(config, skwd_config::keys::display::BACKGROUND_COLORS)
        .and_then(Value::as_object)
    else {
        return HashMap::new();
    };
    let modes = skwd_config::get(config, skwd_config::keys::display::BACKGROUND_MODES)
        .and_then(Value::as_object);
    colors
        .iter()
        .filter_map(|(name, value)| {
            if modes
                .and_then(|m| m.get(name))
                .and_then(Value::as_str)
                .is_some_and(|mode| mode.eq_ignore_ascii_case("inherit"))
            {
                return None;
            }
            let color = value.as_str()?.trim();
            (!color.is_empty()).then(|| (name.clone(), color.to_string()))
        })
        .collect()
}

fn read_fill_modes(config: &Value) -> HashMap<String, String> {
    let Some(map) =
        skwd_config::get(config, skwd_config::keys::display::FILL_MODES).and_then(Value::as_object)
    else {
        return HashMap::new();
    };
    map.iter()
        .filter_map(|(name, value)| {
            let mode = value.as_str()?.trim();
            (!mode.is_empty()).then(|| (name.clone(), mode.to_string()))
        })
        .collect()
}

fn same_file_path(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}
