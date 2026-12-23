use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde_json::json;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification, FindFirstChangeNotificationW,
    FindNextChangeNotification,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
use windows::core::HSTRING;

use crate::infrastructure::ipc::IpcMsg;
use crate::infrastructure::runtime::Wake;

const DEBOUNCE: Duration = Duration::from_millis(350);
const WAIT_SLICE_MS: u32 = 1000;
const MAX_WATCHED_ROOTS: usize = 60;

#[derive(Clone)]
pub(super) struct LibraryWatcher {
    roots: Arc<Mutex<Vec<PathBuf>>>,
    reload_event: usize,
}

impl LibraryWatcher {
    pub(super) fn start(initial_roots: Vec<PathBuf>, wake_tx: UnboundedSender<Wake>) -> Option<Self> {
        let reload_handle = unsafe { CreateEventW(None, false, false, None) }.ok()?;
        let roots = Arc::new(Mutex::new(initial_roots));
        let worker_roots = Arc::clone(&roots);
        let raw_event = reload_handle.0 as usize;

        std::thread::Builder::new()
            .name("win-fs-watch".into())
            .spawn(move || watcher_loop(raw_event, &worker_roots, &wake_tx))
            .ok()?;

        Some(Self { roots, reload_event: raw_event })
    }

    pub(super) fn set_roots(&self, new_roots: Vec<PathBuf>) {
        let mut guard = self.roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard == new_roots {
            return;
        }
        *guard = new_roots;
        drop(guard);
        let handle = HANDLE(self.reload_event as *mut core::ffi::c_void);
        let _ = unsafe { SetEvent(handle) };
    }
}

fn watcher_loop(
    raw_reload_event: usize,
    roots: &Arc<Mutex<Vec<PathBuf>>>,
    wake_tx: &UnboundedSender<Wake>,
) {
    let reload_handle = HANDLE(raw_reload_event as *mut core::ffi::c_void);
    let mut watched_handles = open_root_handles(roots);
    let mut dirty = false;

    loop {
        if wake_tx.is_closed() {
            break;
        }
        let mut handles = Vec::with_capacity(1 + watched_handles.len());
        handles.push(reload_handle);
        handles.extend_from_slice(&watched_handles);

        let timeout = if dirty { DEBOUNCE.as_millis() as u32 } else { WAIT_SLICE_MS };
        let result = unsafe { WaitForMultipleObjects(&handles, false, timeout) };

        if result == WAIT_TIMEOUT {
            if dirty {
                dirty = false;
                info!("windows directory watcher: library files changed, refreshing");
                let event = wall_proto::ev::ConfigChanged { library_changed: true };
                let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Event {
                    name: wall_proto::ev::CONFIG_CHANGED.to_string(),
                    data: serde_json::to_value(event).unwrap_or(json!({})),
                }));
            }
            continue;
        }

        let base = WAIT_OBJECT_0.0;
        let idx = result.0.wrapping_sub(base) as usize;
        if idx == 0 {
            close_root_handles(&mut watched_handles);
            watched_handles = open_root_handles(roots);
            dirty = false;
        } else if idx < handles.len() {
            dirty = true;
            let triggered = handles[idx];
            if unsafe { FindNextChangeNotification(triggered) }.is_err() {
                warn!("windows directory watcher: FindNextChangeNotification failed, reopening");
                close_root_handles(&mut watched_handles);
                watched_handles = open_root_handles(roots);
            }
        } else {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    close_root_handles(&mut watched_handles);
    let _ = unsafe { CloseHandle(reload_handle) };
}

fn open_root_handles(roots: &Arc<Mutex<Vec<PathBuf>>>) -> Vec<HANDLE> {
    let snapshot = roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;
    let mut handles = Vec::new();
    for root in snapshot.into_iter().take(MAX_WATCHED_ROOTS) {
        if !root.is_dir() {
            continue;
        }
        let path_h = HSTRING::from(root.as_os_str());
        match unsafe { FindFirstChangeNotificationW(&path_h, true, filter) } {
            Ok(handle) if handle != INVALID_HANDLE_VALUE => {
                info!("windows directory watcher: watching {}", root.display());
                handles.push(handle);
            }
            Ok(_) => warn!("windows directory watcher: invalid handle for {}", root.display()),
            Err(err) => warn!("windows directory watcher: failed on {}: {err}", root.display()),
        }
    }
    handles
}

fn close_root_handles(handles: &mut Vec<HANDLE>) {
    for handle in handles.drain(..) {
        let _ = unsafe { FindCloseChangeNotification(handle) };
    }
}
