use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_channel::mpsc::UnboundedSender;
use log::{info, warn};
use serde_json::{Value, json};
use wall_proto::sources::{PreviewResponse, PreviewStatus};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::{PCWSTR, w};

use crate::infrastructure::ipc::IpcMsg;
use crate::infrastructure::runtime::Wake;

pub(super) const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub(super) const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
pub(super) const MAX_PREVIEW_BYTES: u64 = 24 * 1024 * 1024;
pub(super) const MAX_THUMB_BYTES: u64 = 12 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: u32 = 5;
const THUMB_WORKERS: usize = 4;

const INTERNET_SETTINGS_SUBKEY: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
const PROXY_ENABLE_VALUE: PCWSTR = w!("ProxyEnable");
const PROXY_SERVER_VALUE: PCWSTR = w!("ProxyServer");
const PROXY_ENV_VARS: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

struct CachedAgent {
    proxy: Option<String>,
    agent: ureq::Agent,
}

static AGENT: OnceLock<Mutex<Option<CachedAgent>>> = OnceLock::new();
static NOREDIR_AGENT: OnceLock<Mutex<Option<CachedAgent>>> = OnceLock::new();
static PART_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) fn agent() -> ureq::Agent {
    cached_agent(&AGENT, None)
}

fn noredir_agent() -> ureq::Agent {
    cached_agent(&NOREDIR_AGENT, Some(0))
}

fn cached_agent(
    slot: &OnceLock<Mutex<Option<CachedAgent>>>,
    redirects: Option<u32>,
) -> ureq::Agent {
    let proxy = resolve_proxy_url();
    let mutex = slot.get_or_init(|| Mutex::new(None));
    let mut guard = mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(cached) = guard.as_ref()
        && cached.proxy == proxy
    {
        return cached.agent.clone();
    }
    if redirects.is_none() {
        match proxy.as_deref() {
            Some(url) => info!("windows http client using proxy: {}", redact_proxy_url(url)),
            None => info!("windows http client using direct connection"),
        }
    }
    let agent = build_agent(proxy.as_deref(), redirects);
    *guard = Some(CachedAgent { proxy, agent: agent.clone() });
    agent
}

fn build_agent(proxy_url: Option<&str>, redirects: Option<u32>) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(READ_TIMEOUT);
    if let Some(limit) = redirects {
        builder = builder.redirects(limit);
    }
    if let Some(url) = proxy_url {
        match ureq::Proxy::new(url) {
            Ok(proxy) => builder = builder.proxy(proxy),
            Err(err) => warn!("ignoring invalid proxy {}: {err}", redact_proxy_url(url)),
        }
    }
    builder.build()
}

fn resolve_proxy_url() -> Option<String> {
    for var in PROXY_ENV_VARS {
        if let Ok(raw) = std::env::var(var)
            && !raw.trim().is_empty()
            && let Some(url) = normalize_proxy_url(&raw)
        {
            return Some(url);
        }
    }
    resolve_windows_system_proxy()
}

fn resolve_windows_system_proxy() -> Option<String> {
    let enabled = read_registry_dword(INTERNET_SETTINGS_SUBKEY, PROXY_ENABLE_VALUE)?;
    if enabled == 0 {
        return None;
    }
    let server = read_registry_string(INTERNET_SETTINGS_SUBKEY, PROXY_SERVER_VALUE)?;
    parse_windows_proxy_server(&server)
}

pub(super) fn parse_windows_proxy_server(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('=') {
        let mut https_entry: Option<&str> = None;
        let mut http_entry: Option<&str> = None;
        for part in trimmed.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            let Some((scheme, value)) = part.split_once('=') else {
                continue;
            };
            let scheme = scheme.trim();
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if scheme.eq_ignore_ascii_case("https") {
                https_entry = Some(value);
            } else if scheme.eq_ignore_ascii_case("http") {
                http_entry = Some(value);
            }
        }
        return https_entry
            .and_then(normalize_proxy_url)
            .or_else(|| http_entry.and_then(normalize_proxy_url));
    }
    normalize_proxy_url(trimmed)
}

pub(super) fn normalize_proxy_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        if rest.is_empty() {
            return None;
        }
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            return Some(format!("{}://{rest}", scheme.to_ascii_lowercase()));
        }
        return None;
    }
    if trimmed.contains('=') || trimmed.contains(';') {
        return None;
    }
    Some(format!("http://{trimmed}"))
}

pub(super) fn redact_proxy_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    if let Some((_, host)) = rest.rsplit_once('@') {
        format!("{scheme}://***@{host}")
    } else {
        url.to_string()
    }
}

fn read_registry_dword(subkey: PCWSTR, value_name: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value_name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&raw mut size),
        )
    };
    (status == ERROR_SUCCESS && size == size_of::<u32>() as u32).then_some(data)
}

fn read_registry_string(subkey: PCWSTR, value_name: PCWSTR) -> Option<String> {
    let mut bytes = 0u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value_name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&raw mut bytes),
        )
    };
    if status != ERROR_SUCCESS || bytes < 2 {
        return None;
    }
    let mut wide = vec![0u16; (bytes as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value_name,
            RRF_RT_REG_SZ,
            None,
            Some(wide.as_mut_ptr().cast()),
            Some(&raw mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = wide.iter().position(|&ch| ch == 0).unwrap_or(wide.len());
    Some(String::from_utf16_lossy(&wide[..len]))
}

pub(super) fn send(request: ureq::Request, provider: &str) -> Result<ureq::Response, String> {
    request.call().map_err(|err| match err {
        ureq::Error::Status(code, _) => format!("{provider} request failed: HTTP {code}"),
        ureq::Error::Transport(t) => format!("{provider} request failed: {t}"),
    })
}

pub(super) fn read_text(request: ureq::Request, provider: &str) -> Result<String, String> {
    send(request, provider)?
        .into_string()
        .map_err(|err| format!("{provider} response decode failed: {err}"))
}

pub(in crate::infrastructure::windows) fn require_source(
    source: &str,
    raw: &str,
) -> Result<(), String> {
    wall_proto::net::require_public(raw)?;
    let (_, host) = wall_proto::net::scheme_host(raw).unwrap_or_default();
    if !source_host_allowed(source, &host) {
        return Err(format!("blocked non-{source} host: {host}"));
    }
    Ok(())
}

fn wallhaven_host(host: &str) -> bool {
    matches!(host, "wallhaven.cc" | "whvn.cc")
        || host.ends_with(".wallhaven.cc")
        || host.ends_with(".whvn.cc")
}

pub(super) fn source_host_allowed(source: &str, host: &str) -> bool {
    match source {
        "wallhaven" => wallhaven_host(host),
        "unsplash" => host == "unsplash.com" || host.ends_with(".unsplash.com"),
        "pexels" => host == "pexels.com" || host.ends_with(".pexels.com"),
        "pixiv" => wall_proto::pixiv::is_image_host(host),
        "youtube" => host.ends_with(".ytimg.com") || host.ends_with(".ggpht.com"),
        "steam" => {
            host == "steamstatic.com"
                || host.ends_with(".steamstatic.com")
                || host == "steamusercontent.com"
                || host.ends_with(".steamusercontent.com")
                || host.ends_with(".akamaihd.net")
        }
        "bing" => host == "bing.com" || host.ends_with(".bing.com"),
        _ => false,
    }
}

pub(super) fn source_referer(source: &str) -> Option<&'static str> {
    match source {
        "pixiv" => Some(wall_proto::pixiv::IMAGE_REFERER),
        _ => None,
    }
}

pub(super) fn get_guarded<F>(
    url: &str,
    referer: Option<&str>,
    policy: &F,
) -> Result<ureq::Response, String>
where
    F: Fn(&str) -> Result<(), String>,
{
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        policy(&current)?;
        let mut req = noredir_agent().get(&current).set("User-Agent", USER_AGENT);
        if let Some(referer) = referer {
            req = req.set("Referer", referer);
        }
        let resp = send(req, "Remote media")?;
        if (300..400).contains(&resp.status()) {
            let loc = resp
                .header("Location")
                .ok_or_else(|| String::from("redirect without Location header"))?;
            current = wall_proto::net::resolve_redirect(&current, loc)
                .ok_or_else(|| String::from("blocked invalid redirect location"))?;
            continue;
        }
        return Ok(resp);
    }
    Err(String::from("too many redirects"))
}

pub(super) fn ext_from_url(url: &str) -> &'static str {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let ext = Path::new(path_part)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => "png",
        Some("webp") => "webp",
        Some("gif") => "gif",
        Some("bmp") => "bmp",
        _ => "jpg",
    }
}

pub(super) fn safe_segment(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(96)
        .collect();
    if clean.is_empty() { String::from("item") } else { clean }
}

pub(super) fn remote_thumb_path(cache_dir: &Path, source: &str, id: &str, url: &str) -> PathBuf {
    let ext = ext_from_url(url);
    cache_dir
        .join("remote-thumbs")
        .join(safe_segment(source))
        .join(format!("{}.{ext}", safe_segment(id)))
}

pub(super) fn remote_preview_path(cache_dir: &Path, source: &str, cache_id: &str, url: &str) -> PathBuf {
    let ext = ext_from_url(url);
    cache_dir
        .join("remote-previews")
        .join(safe_segment(source))
        .join(format!("{}.{ext}", safe_segment(cache_id)))
}

pub(super) fn fetch_image_atomic<F>(
    url: &str,
    dest: &Path,
    max_bytes: u64,
    referer: Option<&str>,
    policy: &F,
) -> Result<(), String>
where
    F: Fn(&str) -> Result<(), String>,
{
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("create cache dir {}: {err}", parent.display()))?;
    }
    let resp = get_guarded(url, referer, policy)?;
    if let Some(len) = resp.header("Content-Length").and_then(|s| s.parse::<u64>().ok())
        && len > max_bytes
    {
        return Err(format!("remote image exceeds size limit ({len} > {max_bytes} bytes)"));
    }

    let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_extension(format!("part-{seq}"));
    let write_res = (|| -> Result<(), String> {
        let mut reader = resp.into_reader();
        let mut out =
            File::create(&tmp).map_err(|err| format!("create temp file {}: {err}", tmp.display()))?;
        let mut buf = [0u8; 16 * 1024];
        let mut written = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(|err| format!("read remote image: {err}"))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > max_bytes {
                return Err(format!("remote image exceeded {max_bytes} byte limit"));
            }
            out.write_all(&buf[..n]).map_err(|err| format!("write temp image: {err}"))?;
        }
        if written == 0 {
            return Err(String::from("remote image was empty"));
        }
        out.flush().map_err(|err| format!("flush temp image: {err}"))?;
        drop(out);
        validate_image_file(&tmp)?;
        let _ = std::fs::remove_file(dest);
        std::fs::rename(&tmp, dest)
            .map_err(|err| format!("finalize image {}: {err}", dest.display()))?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_res
}

pub(super) fn validate_image_file(path: &Path) -> Result<(), String> {
    let reader = image::ImageReader::open(path)
        .map_err(|err| format!("open image {}: {err}", path.display()))?
        .with_guessed_format()
        .map_err(|err| format!("detect image format {}: {err}", path.display()))?;
    if reader.format().is_none() {
        return Err(format!("unrecognized image format: {}", path.display()));
    }
    Ok(())
}

pub(super) struct RemoteThumbJob {
    pub source: String,
    pub id: String,
    pub url: String,
    pub dest: PathBuf,
}

#[derive(Clone)]
pub(in crate::infrastructure::windows) struct RemoteMediaWorkers {
    thumb_tx: Sender<RemoteThumbJob>,
    inflight_thumbs: Arc<Mutex<HashSet<PathBuf>>>,
    inflight_previews: Arc<Mutex<HashSet<PathBuf>>>,
    wake_tx: UnboundedSender<Wake>,
}

impl RemoteMediaWorkers {
    pub(in crate::infrastructure::windows) fn start(wake_tx: UnboundedSender<Wake>) -> Self {
        let (thumb_tx, thumb_rx) = mpsc::channel::<RemoteThumbJob>();
        let rx = Arc::new(Mutex::new(thumb_rx));
        let inflight_thumbs = Arc::new(Mutex::new(HashSet::new()));
        let inflight_previews = Arc::new(Mutex::new(HashSet::new()));

        for idx in 0..THUMB_WORKERS {
            let worker_rx = Arc::clone(&rx);
            let worker_inflight = Arc::clone(&inflight_thumbs);
            let worker_wake = wake_tx.clone();
            std::thread::Builder::new()
                .name(format!("win-remote-thumb-{idx}"))
                .spawn(move || thumb_worker_loop(&worker_rx, &worker_inflight, &worker_wake))
                .expect("spawn remote thumbnail worker");
        }

        Self { thumb_tx, inflight_thumbs, inflight_previews, wake_tx }
    }

    pub(super) fn enqueue_thumbs(&self, jobs: Vec<RemoteThumbJob>) {
        for job in jobs {
            if job.url.is_empty() {
                continue;
            }
            if job.dest.is_file() {
                publish_remote_thumb(&self.wake_tx, &job.id, &job.dest);
                continue;
            }
            let inserted = {
                let mut guard = self
                    .inflight_thumbs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.insert(job.dest.clone())
            };
            if inserted {
                let _ = self.thumb_tx.send(job);
            }
        }
    }
}

fn thumb_worker_loop(
    rx: &Arc<Mutex<Receiver<RemoteThumbJob>>>,
    inflight: &Arc<Mutex<HashSet<PathBuf>>>,
    wake_tx: &UnboundedSender<Wake>,
) {
    loop {
        let job = {
            let receiver = rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            receiver.recv()
        };
        let Ok(job) = job else {
            break;
        };
        let source = job.source.clone();
        let referer = source_referer(&source);
        let policy = move |url: &str| require_source(&source, url);
        if job.dest.is_file()
            || fetch_image_atomic(&job.url, &job.dest, MAX_THUMB_BYTES, referer, &policy).is_ok()
        {
            publish_remote_thumb(wake_tx, &job.id, &job.dest);
        }
        let mut guard = inflight.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&job.dest);
    }
}

fn publish_remote_thumb(wake_tx: &UnboundedSender<Wake>, id: &str, path: &Path) {
    let payload = wall_proto::ev::RemoteThumb {
        id: id.to_string(),
        path: path.to_string_lossy().into_owned(),
    };
    send_ipc_event(
        wake_tx,
        wall_proto::ev::REMOTE_THUMB,
        serde_json::to_value(payload).unwrap_or(json!({})),
    );
}

pub(super) fn publish_preview_ready(
    wake_tx: &UnboundedSender<Wake>,
    id: &str,
    source: &str,
    url: &str,
    path: &str,
    error: &str,
) {
    let payload = wall_proto::ev::PreviewReady {
        id: id.to_string(),
        path: path.to_string(),
        source: source.to_string(),
        url: url.to_string(),
        error: error.to_string(),
    };
    send_ipc_event(
        wake_tx,
        wall_proto::ev::PREVIEW_READY,
        serde_json::to_value(payload).unwrap_or(json!({})),
    );
}

#[allow(clippy::too_many_arguments)]
pub(in crate::infrastructure::windows) fn handle_preview<F>(
    workers: &RemoteMediaWorkers,
    cache_dir: &Path,
    source: &str,
    id: &str,
    cache_id: &str,
    url: String,
    refresh: bool,
    policy: F,
) -> Value
where
    F: Fn(&str) -> Result<(), String> + Send + 'static,
{
    let dest = remote_preview_path(cache_dir, source, cache_id, &url);
    if !refresh && dest.is_file() && validate_image_file(&dest).is_ok() {
        let path_str = dest.to_string_lossy().into_owned();
        publish_preview_ready(&workers.wake_tx, id, source, &url, &path_str, "");
        return json!(PreviewResponse {
            id: id.to_string(),
            status: PreviewStatus::Ready,
            path: Some(path_str),
        });
    }

    let inserted = {
        let mut guard = workers
            .inflight_previews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(dest.clone())
    };
    if !inserted {
        return json!(PreviewResponse {
            id: id.to_string(),
            status: PreviewStatus::Fetching,
            path: None,
        });
    }

    let inflight = Arc::clone(&workers.inflight_previews);
    let wake_tx = workers.wake_tx.clone();
    let id_owned = id.to_string();
    let source_owned = source.to_string();
    let _ = std::thread::Builder::new().name("win-remote-preview".into()).spawn(move || {
        if refresh {
            let _ = std::fs::remove_file(&dest);
        }
        let referer = source_referer(&source_owned);
        match fetch_image_atomic(&url, &dest, MAX_PREVIEW_BYTES, referer, &policy) {
            Ok(()) => {
                publish_preview_ready(
                    &wake_tx,
                    &id_owned,
                    &source_owned,
                    &url,
                    &dest.to_string_lossy(),
                    "",
                );
            }
            Err(err) => {
                warn!("windows remote preview fetch failed ({source_owned}/{id_owned}): {err}");
                publish_preview_ready(&wake_tx, &id_owned, &source_owned, &url, "", &err);
            }
        }
        let mut guard = inflight.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&dest);
    });

    json!(PreviewResponse {
        id: id.to_string(),
        status: PreviewStatus::Fetching,
        path: None,
    })
}

pub(super) fn publish_download_event(
    wake_tx: &UnboundedSender<Wake>,
    event: &wall_proto::DownloadEvent,
) {
    send_ipc_event(wake_tx, wall_proto::ev::DOWNLOAD, event.to_value());
}

pub(super) fn send_ipc_event(wake_tx: &UnboundedSender<Wake>, name: &str, data: Value) {
    let _ = wake_tx.unbounded_send(Wake::Ipc(IpcMsg::Event {
        name: name.to_string(),
        data,
    }));
}

pub(super) fn primary_library_dir(config: &Value) -> PathBuf {
    skwd_config::library_folders(config)
        .into_iter()
        .find(|p| !p.trim().is_empty())
        .map_or_else(|| PathBuf::from(skwd_config::wallpaper_dir(config)), PathBuf::from)
}

pub(super) fn library_file_for_prefix(
    folders: &[String],
    prefix: &str,
    id: &str,
) -> Option<PathBuf> {
    let needle = format!("{prefix}-{}.", safe_segment(id));
    for folder in folders {
        let Ok(rd) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in rd.flatten() {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if text.starts_with(&needle) && entry.path().is_file() {
                return Some(entry.path());
            }
        }
    }
    None
}

pub(super) fn library_ids_for_prefix(folders: &[String], prefix: &str) -> HashSet<String> {
    let head = format!("{prefix}-");
    let mut set = HashSet::new();
    for folder in folders {
        let Ok(rd) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in rd.flatten() {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if let Some(rest) = text.strip_prefix(&head)
                && let Some((stem, _)) = rest.rsplit_once('.')
                && !stem.is_empty()
            {
                set.insert(stem.to_string());
            }
        }
    }
    set
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
