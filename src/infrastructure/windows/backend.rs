use std::collections::HashMap;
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
    apply_static_wallpaper, current_desktop_wallpaper, enumerate_monitors, move_to_recycle_bin,
};
use super::metadata::{CachedAnalysis, LibraryStore};
use super::scanner::{PendingThumb, read_config_json, scan_library};
use super::thumbnails::generate_thumbnail_and_analysis;
use super::video::{
    PlaybackPolicy, VideoPlayer, generate_video_thumbnail_and_analysis, playback_status_json,
};
use super::watcher::LibraryWatcher;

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
    fill: String,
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
        std::thread::Builder::new()
            .name("win-backend".into())
            .spawn(move || backend_loop(&cmd_rx, &wake_tx))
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

fn backend_loop(cmd_rx: &Receiver<RpcCommand>, wake_tx: &UnboundedSender<Wake>) {
    let config = read_config_json();
    let cache_dir = PathBuf::from(skwd_config::cache_dir_of(&config));
    let store = Arc::new(Mutex::new(LibraryStore::load(&cache_dir)));
    let (thumb_tx, thumb_rx) = mpsc::channel::<PendingThumb>();
    let video_player = VideoPlayer::start(wake_tx.clone());
    video_player.update_policy(PlaybackPolicy::from_config(&config));
    let mut current = detect_initial_wallpaper(&config);
    let mut path_to_key: HashMap<String, String> = HashMap::new();
    let mut theme_preview_cache: HashMap<String, Value> = HashMap::new();
    let initial_roots: Vec<PathBuf> = skwd_config::library_folders(&config)
        .into_iter()
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    let fs_watcher = LibraryWatcher::start(initial_roots, wake_tx.clone());

    let watch_wake = wake_tx.clone();
    let watch_fs = fs_watcher.clone();
    let watch_video = video_player.clone();
    std::thread::Builder::new()
        .name("win-config-watch".into())
        .spawn(move || config_watcher_loop(&watch_wake, watch_fs.as_ref(), &watch_video))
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
                fs_watcher.as_ref(),
            );
            send_ok(wake_tx, cmd.id, list_result);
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
            &mut path_to_key,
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
    path_to_key: &mut HashMap<String, String>,
    theme_preview_cache: &mut HashMap<String, Value>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, wall_proto::ErrorInfo> {
    match method {
        wall_proto::rpc::WALL_LIST => {
            Ok(handle_wall_list(cache_dir, store, thumb_tx, path_to_key, fs_watcher))
        }
        wall_proto::rpc::WALL_APPLY => handle_wall_apply(
            params,
            request_id,
            cache_dir,
            store,
            video_player,
            path_to_key,
            current,
            wake_tx,
        ),
        wall_proto::rpc::WALL_SET_AUDIO => {
            let mute = params.get("mute").and_then(Value::as_bool);
            let volume = params.get("volume").and_then(Value::as_u64).map(|v| v.min(100) as u32);
            video_player.set_audio(mute, volume);
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_SET_PAUSED => {
            let paused = params.get("paused").and_then(Value::as_bool).unwrap_or(false);
            video_player.set_manual_paused(paused);
            Ok(json!({ "ok": true }))
        }
        wall_proto::rpc::WALL_REMOVE => {
            handle_wall_remove(params, cache_dir, store, video_player, path_to_key, current, wake_tx)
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
            let key = params.get("key").and_then(Value::as_str).unwrap_or_default();
            if !key.is_empty() {
                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = guard.analysis.remove(key)
                    && !entry.thumb.is_empty()
                {
                    let _ = std::fs::remove_file(&entry.thumb);
                }
                guard.save(cache_dir);
            }
            let _ = handle_wall_list(cache_dir, store, thumb_tx, path_to_key, fs_watcher);
            Ok(json!({ "scheduled": true }))
        }
        wall_proto::rpc::WALL_OUTPUTS => Ok(outputs_response(current, video_player)),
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

fn handle_wall_list(
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    thumb_tx: &Sender<PendingThumb>,
    path_to_key: &mut HashMap<String, String>,
    fs_watcher: Option<&LibraryWatcher>,
) -> Value {
    let config = read_config_json();
    let scan = {
        let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        scan_library(&config, cache_dir, &guard)
    };
    if let Some(watcher) = fs_watcher {
        watcher.set_roots(scan.roots.clone());
    }
    path_to_key.clear();
    for item in &scan.items {
        if let (Some(path), Some(key)) = (&item.path, &item.key) {
            path_to_key.insert(path.clone(), key.clone());
        }
    }
    info!(
        "windows library scan: roots={:?} -> {} wallpapers ({} static, {} video, {} thumbs queued)",
        scan.roots,
        scan.items.len(),
        scan.static_count,
        scan.video_count,
        scan.pending_thumbs.len()
    );
    for pending in scan.pending_thumbs {
        let _ = thumb_tx.send(pending);
    }
    json!({ "wallpapers": scan.items })
}

fn handle_wall_remove(
    params: &Value,
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    video_player: &VideoPlayer,
    path_to_key: &mut HashMap<String, String>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, wall_proto::ErrorInfo> {
    let parsed: wall_proto::WallRemoveParams =
        serde_json::from_value(params.clone()).unwrap_or_default();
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
    }

    let path = Path::new(&path_str);
    move_to_recycle_bin(path)
        .map_err(|message| wall_proto::ErrorInfo { code: -32000, message })?;

    let key = path_to_key.remove(&path_str).unwrap_or_else(|| {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        format!("static:{name}")
    });
    {
        let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.favourites.remove(&key);
        guard.hidden.remove(&key);
        guard.tags.remove(&key);
        if let Some(entry) = guard.analysis.remove(&key)
            && !entry.thumb.is_empty()
        {
            let _ = std::fs::remove_file(&entry.thumb);
        }
        guard.save(cache_dir);
    }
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

#[allow(clippy::too_many_arguments)]
fn handle_wall_apply(
    params: &Value,
    request_id: u64,
    cache_dir: &Path,
    store: &Arc<Mutex<LibraryStore>>,
    video_player: &VideoPlayer,
    path_to_key: &HashMap<String, String>,
    current: &mut CurrentWallpaper,
    wake_tx: &UnboundedSender<Wake>,
) -> Result<Value, wall_proto::ErrorInfo> {
    let kind = params.get("type").and_then(Value::as_str).unwrap_or(wall_proto::kind::STATIC);
    if kind != wall_proto::kind::STATIC && kind != wall_proto::kind::VIDEO {
        return Err(wall_proto::ErrorInfo {
            code: -32000,
            message: format!("wallpaper type '{kind}' is not implemented on Windows yet"),
        });
    }
    let path_str = params.get("path").and_then(Value::as_str).unwrap_or_default();
    if path_str.is_empty() {
        return Err(wall_proto::ErrorInfo {
            code: -32602,
            message: String::from("wall.apply requires a non-empty path"),
        });
    }

    let config = read_config_json();
    let fill_mode = resolve_fill_mode(&config, params);
    let fill_color =
        skwd_config::str_at(&config, skwd_config::keys::display::FILL_COLOR, "#000000");

    let source_path = Path::new(path_str);
    let apply_token = params
        .get("apply_token")
        .and_then(Value::as_str)
        .map(str::to_string);

    if kind == wall_proto::kind::VIDEO {
        let fill_modes = read_fill_modes(&config);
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
            fill_mode.clone(),
            fill_modes,
            &fill_color,
            mute,
            volume,
            policy,
        ) {
            Ok(()) => {
                info!(
                    "windows video wallpaper applied: {} (fill={fill_mode}, mute={mute}, vol={volume})",
                    source_path.display()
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
                    guard.save(cache_dir);
                }
                current.kind = wall_proto::kind::VIDEO.to_string();
                current.path = path_str.to_string();
                current.name.clone_from(&name);
                current.fill = fill_mode;

                emit_apply_success(
                    wake_tx,
                    request_id,
                    key,
                    wall_proto::kind::VIDEO,
                    path_str,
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
        // Tear down any active video wallpaper host window first so static wallpaper shows through.
        video_player.stop();
        match apply_static_wallpaper(source_path, &fill_mode, &fill_color, cache_dir) {
            Ok(applied_path) => {
                info!(
                    "windows wallpaper applied: {} (fill={fill_mode})",
                    applied_path.display()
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
                    .unwrap_or_else(|| format!("static:{name}"));
                {
                    let mut guard =
                        store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.record_apply(&key);
                    guard.save(cache_dir);
                }
                current.kind = wall_proto::kind::STATIC.to_string();
                current.path = path_str.to_string();
                current.name.clone_from(&name);
                current.fill = fill_mode;

                emit_apply_success(
                    wake_tx,
                    request_id,
                    key,
                    wall_proto::kind::STATIC,
                    path_str,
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
fn emit_apply_success(
    wake_tx: &UnboundedSender<Wake>,
    request_id: u64,
    key: String,
    kind: &str,
    path_str: &str,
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
        we_id: None,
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

fn outputs_response(current: &CurrentWallpaper, video_player: &VideoPlayer) -> Value {
    let config = read_config_json();
    let fill_modes = read_fill_modes(&config);
    let snap = video_player.snapshot();
    let is_video = snap.active && current.kind == wall_proto::kind::VIDEO;
    let outputs: Vec<wall_proto::OutputStatus> = enumerate_monitors()
        .into_iter()
        .map(|mon| {
            let effective_fill = fill_modes
                .get(&mon.name)
                .filter(|v| !v.is_empty())
                .cloned()
                .unwrap_or_else(|| current.fill.clone());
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
                } else if is_video {
                    wall_proto::kind::VIDEO.to_string()
                } else {
                    wall_proto::kind::STATIC.to_string()
                },
                path: current.path.clone(),
                we_id: String::new(),
                mute: if is_video { snap.mute } else { true },
                volume: if is_video { snap.volume } else { 0 },
                fill: effective_fill,
                audio_shared: is_video,
                paused: is_video && snap.is_paused(),
                manual_paused: is_video && snap.manual_paused,
            }
        })
        .collect();
    json!({ "outputs": outputs })
}

fn status_response(watching: bool, video_player: &VideoPlayer) -> Value {
    let config = read_config_json();
    let roots: Vec<wall_proto::LibraryWatchRootStatus> = skwd_config::library_folders(&config)
        .into_iter()
        .map(|path| wall_proto::LibraryWatchRootStatus {
            path,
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
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": {
            "name": wall_proto::PROTOCOL_NAME,
            "version": wall_proto::PROTOCOL_VERSION,
        },
        "capabilities": [],
        "playback": playback,
        "steam_helper_available": false,
        "steam_client_available": false,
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
) {
    let path = skwd_config::config_path();
    let mut last_stamp = file_stamp(&path);
    let initial = read_config_json();
    let mut last_folders = skwd_config::library_folders(&initial);
    let mut last_excluded = skwd_config::excluded_folders(&initial);

    loop {
        std::thread::sleep(Duration::from_millis(300));
        if wake_tx.is_closed() {
            break;
        }
        let stamp = file_stamp(&path);
        if stamp == last_stamp {
            continue;
        }
        last_stamp = stamp;
        let current = read_config_json();
        video_player.update_policy(PlaybackPolicy::from_config(&current));
        let fill_mode =
            skwd_config::str_at(&current, skwd_config::keys::display::FILL_MODE, "fill");
        let fill_color =
            skwd_config::str_at(&current, skwd_config::keys::display::FILL_COLOR, "#000000");
        video_player.set_fill(fill_mode, read_fill_modes(&current), &fill_color);
        let folders = skwd_config::library_folders(&current);
        let excluded = skwd_config::excluded_folders(&current);
        let library_changed = folders != last_folders || excluded != last_excluded;
        if library_changed && let Some(watcher) = fs_watcher {
            watcher.set_roots(folders.iter().map(PathBuf::from).collect());
        }
        last_folders = folders;
        last_excluded = excluded;
        info!("windows config changed (library_changed={library_changed})");
        let event = wall_proto::ev::ConfigChanged { library_changed };
        send_event(
            wake_tx,
            wall_proto::ev::CONFIG_CHANGED,
            serde_json::to_value(event).unwrap_or(json!({})),
        );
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
        fill: pos_fill,
    }
}

fn resolve_fill_mode(config: &Value, params: &Value) -> String {
    if let Some(explicit) = params.get("fill").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        return explicit.to_string();
    }
    if let Some(output) = params.get("output").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        let key = format!("{}.{output}", skwd_config::keys::display::FILL_MODES);
        let per_output = skwd_config::str_at(config, &key, "");
        if !per_output.is_empty() {
            return per_output;
        }
    }
    skwd_config::str_at(config, skwd_config::keys::display::FILL_MODE, "fill")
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
