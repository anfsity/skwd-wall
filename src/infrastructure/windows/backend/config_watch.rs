use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime};

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde_json::{Value, json};
use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::HSTRING;

use crate::infrastructure::runtime::Wake;

use super::super::scanner::read_config_json;
use super::super::sources::is_steam_running;
use super::super::video::{PlaybackPolicy, VideoPlayer};
use super::super::watcher::LibraryWatcher;
use super::super::we::discover_we;
use super::apply_flow::read_static_fill_spec;
use super::service::{RpcCommand, send_event, steam_config_fingerprint, watched_roots};

const WAIT_SLICE_MS: u32 = 2000;
const MISSING_DIR_POLL: Duration = Duration::from_secs(1);
const ATOMIC_WRITE_SETTLE: Duration = Duration::from_millis(40);

pub(super) fn spawn(
    wake_tx: UnboundedSender<Wake>,
    fs_watcher: Option<LibraryWatcher>,
    video_player: VideoPlayer,
    cmd_tx: Sender<RpcCommand>,
) {
    std::thread::Builder::new()
        .name("win-config-watch".into())
        .spawn(move || {
            config_watcher_loop(&wake_tx, fs_watcher.as_ref(), &video_player, &cmd_tx);
        })
        .expect("spawn windows config watcher");
}

fn open_dir_watch(dir: &Path) -> Option<HANDLE> {
    if !dir.is_dir() {
        return None;
    }
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;
    let path_h = HSTRING::from(dir.as_os_str());
    match unsafe { FindFirstChangeNotificationW(&path_h, false, filter) } {
        Ok(handle) if handle != INVALID_HANDLE_VALUE => Some(handle),
        Ok(_) => {
            warn!("windows config watcher: invalid handle for {}", dir.display());
            None
        }
        Err(err) => {
            warn!("windows config watcher: failed on {}: {err}", dir.display());
            None
        }
    }
}

fn config_watcher_loop(
    wake_tx: &UnboundedSender<Wake>,
    fs_watcher: Option<&LibraryWatcher>,
    video_player: &VideoPlayer,
    cmd_tx: &Sender<RpcCommand>,
) {
    let path = skwd_config::config_path();
    let watch_dir = path.parent().map(Path::to_path_buf);
    let mut watch_handle = watch_dir.as_deref().and_then(open_dir_watch);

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

    loop {
        if wake_tx.is_closed() {
            break;
        }

        let woke_by_fs = if let Some(handle) = watch_handle {
            let status = unsafe { WaitForSingleObject(handle, WAIT_SLICE_MS) };
            if status == WAIT_OBJECT_0 {
                std::thread::sleep(ATOMIC_WRITE_SETTLE);
                if unsafe { FindNextChangeNotification(handle) }.is_err() {
                    let _ = unsafe { FindCloseChangeNotification(handle) };
                    watch_handle = watch_dir.as_deref().and_then(open_dir_watch);
                }
                true
            } else if status == WAIT_TIMEOUT {
                false
            } else {
                let _ = unsafe { FindCloseChangeNotification(handle) };
                watch_handle = watch_dir.as_deref().and_then(open_dir_watch);
                std::thread::sleep(MISSING_DIR_POLL);
                false
            }
        } else {
            std::thread::sleep(MISSING_DIR_POLL);
            watch_handle = watch_dir.as_deref().and_then(open_dir_watch);
            false
        };

        if wake_tx.is_closed() {
            break;
        }

        let stamp = file_stamp(&path);
        if stamp == last_stamp {
            if !woke_by_fs && last_steam.0 {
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

    if let Some(handle) = watch_handle {
        let _ = unsafe { FindCloseChangeNotification(handle) };
    }
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}
