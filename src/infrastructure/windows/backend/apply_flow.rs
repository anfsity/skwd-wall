use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde_json::{Value, json};

use crate::infrastructure::runtime::Wake;

use super::super::apply::{
    StaticFillSpec, apply_static_wallpaper, current_desktop_wallpaper, enumerate_monitors,
};
use super::super::metadata::{LastActiveWallpaper, LibraryStore};
use super::super::scanner::read_config_json;
use super::super::video::{PlaybackPolicy, VideoPlayer};
use super::super::we::{WeController, build_apply_properties_payload, discover_we, read_properties};
use super::service::send_event;

#[derive(Default)]
pub(super) struct CurrentWallpaper {
    pub(super) kind: String,
    pub(super) path: String,
    pub(super) name: String,
    pub(super) we_id: String,
    pub(super) fill: String,
    pub(super) applied_static_spec: Option<StaticFillSpec>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_wall_apply(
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
    let apply_token = params.get("apply_token").and_then(Value::as_str).map(str::to_string);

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

pub(super) fn handle_we_properties(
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

pub(super) fn handle_set_we_property(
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

pub(super) fn handle_reload_we(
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

pub(super) fn refresh_static_wallpaper_fill(cache_dir: &Path, current: &mut CurrentWallpaper) {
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

pub(super) fn restore_wallpaper_on_startup(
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

pub(super) fn detect_initial_wallpaper(config: &Value) -> CurrentWallpaper {
    let default_fill = skwd_config::str_at(config, skwd_config::keys::display::FILL_MODE, "fill");
    let Some((path, pos_fill)) = current_desktop_wallpaper() else {
        return CurrentWallpaper { fill: default_fill, ..CurrentWallpaper::default() };
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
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

pub(super) fn read_static_fill_spec(config: &Value, params: &Value) -> StaticFillSpec {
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

pub(super) fn read_fill_modes(config: &Value) -> HashMap<String, String> {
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

pub(super) fn same_file_path(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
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
