use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde_json::{Value, json};

use crate::infrastructure::ipc::IpcMsg;
use crate::infrastructure::runtime::Wake;

use super::super::apply::{enumerate_monitors, move_to_recycle_bin};
use super::super::metadata::{CachedAnalysis, LibraryStore};
use super::super::scanner::{PendingThumb, read_config_json, scan_library};
use super::super::sources::{
    RemoteMediaWorkers, download_catalog, handle_preview, is_helper_available, is_steam_running,
    require_source, require_workshop_preview, steam_download, steam_preview_cache_id,
    steam_unsubscribe, wallhaven_download,
};
use super::super::thumbnails::generate_thumbnail_and_analysis;
use super::super::video::{
    PlaybackPolicy, VideoPlayer, generate_video_thumbnail_and_analysis, playback_status_json,
};
use super::super::watcher::LibraryWatcher;
use super::super::we::{WeController, discover_we, scan_workshop};
use super::apply_flow::{
    CurrentWallpaper, detect_initial_wallpaper, handle_reload_we, handle_set_we_property,
    handle_wall_apply, handle_we_properties, read_fill_modes, refresh_static_wallpaper_fill,
    restore_wallpaper_on_startup, same_file_path,
};
use super::config_watch;
use super::source_rpc::SourceRpcWorkers;
use super::theme::handle_theme_preview;

const THUMB_WORKERS: usize = 4;

pub(super) struct RpcCommand {
    pub(super) id: u64,
    pub(super) method: String,
    pub(super) params: Value,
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
    let source_rpc = SourceRpcWorkers::start(&cache_dir, &remote_media, wake_tx.clone());
    let initial_we = discover_we(&config);
    let mut we_controller = WeController::new(initial_we.exe.clone());
    let mut current = detect_initial_wallpaper(&config);
    let mut path_to_key: HashMap<String, String> = HashMap::new();
    let we_id_to_dir: Arc<Mutex<HashMap<String, PathBuf>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut theme_preview_cache: HashMap<String, Value> = HashMap::new();
    let initial_roots = watched_roots(&config, &initial_we.workshop_dirs);
    let fs_watcher = LibraryWatcher::start(initial_roots, wake_tx.clone());

    config_watch::spawn(
        wake_tx.clone(),
        fs_watcher.clone(),
        video_player.clone(),
        cmd_tx.clone(),
    );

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
        if source_rpc.try_dispatch(&cmd.method, &cmd.params, cmd.id, &we_id_to_dir) {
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
                let hidden = params
                    .get(wall_proto::rpc_params::HIDDEN)
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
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
        let mut dir_map = we_id_to_dir.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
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

pub(super) fn send_ok(wake_tx: &UnboundedSender<Wake>, id: u64, result: Value) {
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Response {
        id,
        result: Some(result),
        error: None,
    }));
}

pub(super) fn send_err(wake_tx: &UnboundedSender<Wake>, id: u64, error: wall_proto::ErrorInfo) {
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Response {
        id,
        result: None,
        error: Some(error),
    }));
}

pub(super) fn send_event(wake_tx: &UnboundedSender<Wake>, name: &str, data: Value) {
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Event { name: name.to_string(), data }));
}

pub(super) fn steam_config_fingerprint(config: &Value) -> (bool, String, String, String) {
    (
        skwd_config::steam_enabled(config),
        skwd_config::str_at(config, skwd_config::keys::paths::STEAM, ""),
        skwd_config::str_at(config, skwd_config::keys::paths::STEAM_WORKSHOP, ""),
        skwd_config::str_at(config, skwd_config::keys::windows::WALLPAPER_ENGINE_EXE, ""),
    )
}

pub(super) fn watched_roots(config: &Value, workshop_dirs: &[PathBuf]) -> Vec<PathBuf> {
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
