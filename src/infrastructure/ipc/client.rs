#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use futures_channel::mpsc::UnboundedSender;
#[cfg(unix)]
use log::{debug, info, warn};
use serde_json::Value;

#[cfg(unix)]
use crate::infrastructure::executable;
#[cfg(unix)]
use crate::infrastructure::runtime::Wake;

#[cfg(unix)]
const BACKOFF_BASE: Duration = Duration::from_millis(250);
#[cfg(unix)]
const BACKOFF_MAX: Duration = Duration::from_secs(1);
#[cfg(unix)]
const BACKOFF_RESET_AFTER: Duration = Duration::from_secs(5);
#[cfg(unix)]
const LINE_BUF_MAX: usize = 64 * 1024;
#[cfg(unix)]
const SOCKET_WAIT: Duration = Duration::from_secs(15);
#[cfg(unix)]
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(unix)]
const SPAWN_COOLDOWN: Duration = Duration::from_secs(30);
#[derive(Debug, Clone)]
pub enum IpcMsg {
    Connected { list_id: u64 },
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Disconnected,
    Response { id: u64, result: Option<Value>, error: Option<wall_proto::ErrorInfo> },
    Event { name: String, data: Value },
}

#[cfg(unix)]
#[derive(Clone)]
pub struct IpcHandle {
    stream: Arc<Mutex<Option<UnixStream>>>,
    next_id: Arc<AtomicU64>,
}

#[cfg(unix)]
fn resolve_socket_path() -> PathBuf {
    wall_proto::resolve_socket()
}

#[cfg(unix)]
impl IpcHandle {
    #[cfg(test)]
    pub(super) fn disconnected() -> Self {
        Self { stream: Arc::new(Mutex::new(None)), next_id: Arc::new(AtomicU64::new(1)) }
    }

    #[cfg_attr(test, allow(dead_code))]
    pub fn start(tx: UnboundedSender<Wake>) -> Self {
        let handle =
            Self { stream: Arc::new(Mutex::new(None)), next_id: Arc::new(AtomicU64::new(1)) };
        let reader_handle = handle.clone();
        std::thread::Builder::new()
            .name("ipc-reader".into())
            .spawn(move || reader_loop(&reader_handle, &tx, None))
            .expect("spawn ipc reader");
        handle
    }

    pub fn call(&self, method: &str, params: Value) -> u64 {
        let Ok(mut guard) = self.stream.lock() else {
            return 0;
        };
        let Some(stream) = guard.as_mut() else {
            debug!("ipc call {method} dropped: not connected");
            return 0;
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = wall_proto::Request { method: method.to_string(), params, id };
        let mut buf = serde_json::to_vec(&req).unwrap_or_default();
        buf.push(b'\n');
        if let Err(err) = stream.write_all(&buf).and_then(|()| stream.flush()) {
            warn!("ipc write failed: {err}");
            let _ = stream.shutdown(std::net::Shutdown::Both);
            *guard = None;
            return 0;
        }
        id
    }
}

#[cfg(unix)]
fn spawn_walld() {
    let Some(bin) = executable::discover(&["skwd-walld"]) else {
        warn!("executable skwd-walld not found beside Wall or on PATH; start Deck manually");
        return;
    };
    let mut cmd = std::process::Command::new(&bin);
    cmd.stdin(std::process::Stdio::null());
    if crate::infrastructure::runtime::debug() {
        cmd.arg("--debug");
    }
    cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    match cmd.spawn() {
        Ok(_) => info!("spawned resident {}", bin.display()),
        Err(err) => warn!("failed to spawn skwd-walld: {err}"),
    }
}

#[cfg(unix)]
fn reader_loop(handle: &IpcHandle, tx: &UnboundedSender<Wake>, socket: Option<&Path>) {
    let mut backoff = BACKOFF_BASE;
    let mut last_spawn: Option<std::time::Instant> = None;
    loop {
        let path = socket.map_or_else(resolve_socket_path, Path::to_path_buf);
        match UnixStream::connect(&path) {
            Ok(stream) => {
                info!("ipc connected to {}", path.display());
                match serve_connection(handle, tx, stream, &mut backoff) {
                    Served::Ended => {}
                    Served::CloneFailed => {
                        std::thread::sleep(backoff);
                        continue;
                    }
                    Served::WakeGone => return,
                }
            }
            Err(err) => {
                debug!("ipc connect {} failed: {err}", path.display());
                if try_spawn_walld(
                    &path,
                    socket.is_some() || std::env::var_os("SKWD_WALL_V2_SOCK").is_some(),
                    &mut last_spawn,
                ) {
                    continue;
                }
            }
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

#[cfg(unix)]
enum Served {
    Ended,
    CloneFailed,
    WakeGone,
}

#[cfg(unix)]
fn serve_connection(
    handle: &IpcHandle,
    tx: &UnboundedSender<Wake>,
    stream: UnixStream,
    backoff: &mut Duration,
) -> Served {
    let read_stream = match stream.try_clone() {
        Ok(conn) => conn,
        Err(err) => {
            warn!("ipc clone failed: {err}");
            return Served::CloneFailed;
        }
    };
    let connected_at = std::time::Instant::now();
    if let Err(err) = stream.set_write_timeout(Some(WRITE_TIMEOUT)) {
        warn!("ipc write timeout unavailable: {err}");
    }
    if let Ok(mut guard) = handle.stream.lock() {
        *guard = Some(stream);
    }
    handle.call("subscribe", serde_json::json!({"events": ["skwd."]}));
    let list_id = handle.call("wall.list", serde_json::json!({"favourites": false}));
    let _ = tx.unbounded_send(Wake::Ipc(IpcMsg::Connected { list_id }));

    read_session(read_stream, tx);

    info!("ipc disconnected");
    if connected_at.elapsed() > BACKOFF_RESET_AFTER {
        *backoff = BACKOFF_BASE;
    }
    if let Ok(mut guard) = handle.stream.lock() {
        *guard = None;
    }
    if tx.unbounded_send(Wake::Ipc(IpcMsg::Disconnected)).is_ok() {
        Served::Ended
    } else {
        Served::WakeGone
    }
}

#[cfg(unix)]
fn read_session(read_stream: UnixStream, tx: &UnboundedSender<Wake>) {
    let mut reader = BufReader::new(read_stream);
    let mut line = String::new();
    loop {
        line.clear();
        if line.capacity() > LINE_BUF_MAX {
            line.shrink_to(8192);
        }
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        dispatch_line(trimmed, tx);
    }
}

#[cfg(unix)]
fn dispatch_line(line: &str, tx: &UnboundedSender<Wake>) {
    match serde_json::from_str::<wall_proto::ServerMessage>(line) {
        Ok(wall_proto::ServerMessage::Event(ev)) => {
            let _ = tx.unbounded_send(Wake::Ipc(IpcMsg::Event { name: ev.event, data: ev.data }));
        }
        Ok(wall_proto::ServerMessage::Response(res)) => {
            let _ = tx.unbounded_send(Wake::Ipc(IpcMsg::Response {
                id: res.id,
                result: res.result,
                error: res.error,
            }));
        }
        Err(err) => warn!("ipc parse error: {err}; line = {line}"),
    }
}

#[cfg(unix)]
fn try_spawn_walld(
    path: &std::path::Path,
    env_override: bool,
    last_spawn: &mut Option<std::time::Instant>,
) -> bool {
    if !may_spawn_walld(env_override, last_spawn.map(|inst| inst.elapsed())) {
        return false;
    }
    *last_spawn = Some(std::time::Instant::now());
    spawn_walld();
    info!("waiting for skwd-walld to bind {}", path.display());
    wait_for_socket(path, SOCKET_WAIT)
}

#[cfg(unix)]
fn may_spawn_walld(env_override: bool, since_last_spawn: Option<Duration>) -> bool {
    !env_override && since_last_spawn.is_none_or(|elapsed| elapsed >= SPAWN_COOLDOWN)
}

#[cfg(unix)]
fn wait_for_socket(path: &std::path::Path, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if UnixStream::connect(path).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[cfg(all(test, unix))]
mod tests;
