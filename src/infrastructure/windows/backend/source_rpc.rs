use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use futures_channel::mpsc::UnboundedSender;
use serde_json::Value;

use crate::infrastructure::runtime::Wake;

use super::super::scanner::read_config_json;
use super::super::sources::{
    RemoteMediaWorkers, list_catalog, steam_details, steam_search, wallhaven_collections,
    wallhaven_search,
};
use super::service::{send_err, send_ok};

const WORKER_COUNT: usize = 2;

pub(super) struct SourceRpcJob {
    pub(super) request_id: u64,
    pub(super) method: String,
    pub(super) params: Value,
    pub(super) generation: Option<u64>,
    pub(super) local_we_ids: HashSet<String>,
}

struct QueueState {
    jobs: VecDeque<SourceRpcJob>,
    closed: bool,
}

#[derive(Clone)]
pub(super) struct SourceRpcWorkers {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    latest_search_gen: Arc<AtomicU64>,
    wake_tx: UnboundedSender<Wake>,
}

impl SourceRpcWorkers {
    pub(super) fn start(
        cache_dir: &Path,
        remote_media: &RemoteMediaWorkers,
        wake_tx: UnboundedSender<Wake>,
    ) -> Self {
        let queue = Arc::new((
            Mutex::new(QueueState { jobs: VecDeque::new(), closed: false }),
            Condvar::new(),
        ));
        let latest_search_gen = Arc::new(AtomicU64::new(0));

        for worker_idx in 0..WORKER_COUNT {
            let worker_queue = Arc::clone(&queue);
            let worker_gen = Arc::clone(&latest_search_gen);
            let worker_cache = cache_dir.to_path_buf();
            let worker_media = remote_media.clone();
            let worker_wake = wake_tx.clone();
            if let Err(err) = std::thread::Builder::new()
                .name(format!("win-source-rpc-{worker_idx}"))
                .spawn(move || {
                    worker_loop(
                        &worker_queue,
                        &worker_gen,
                        &worker_cache,
                        &worker_media,
                        &worker_wake,
                    );
                })
            {
                log::warn!("spawn win-source-rpc-{worker_idx} failed: {err}");
            }
        }

        Self { queue, latest_search_gen, wake_tx }
    }

    pub(super) fn try_dispatch(
        &self,
        method: &str,
        params: &Value,
        request_id: u64,
        we_id_to_dir: &Arc<Mutex<HashMap<String, PathBuf>>>,
    ) -> bool {
        if !is_async_source_method(method) {
            return false;
        }
        let generation = search_generation(method, params);
        let latest_gen = generation.map(|g| self.latest_search_gen.fetch_max(g, Ordering::AcqRel).max(g));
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

        let stale_ids = {
            let (lock, cvar) = &*self.queue;
            let mut state = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let stale = latest_gen
                .map(|latest| prune_stale_queued(&mut state.jobs, latest))
                .unwrap_or_default();
            state.jobs.push_back(SourceRpcJob {
                request_id,
                method: method.to_string(),
                params: params.clone(),
                generation,
                local_we_ids,
            });
            cvar.notify_one();
            stale
        };

        for stale_id in stale_ids {
            send_superseded(&self.wake_tx, stale_id);
        }
        true
    }
}

pub(super) fn is_async_source_method(method: &str) -> bool {
    matches!(
        method,
        wall_proto::rpc::WALLHAVEN_SEARCH
            | wall_proto::rpc::WALLHAVEN_COLLECTIONS
            | wall_proto::rpc::STEAM_SEARCH
            | wall_proto::rpc::SOURCE_LIST
            | wall_proto::rpc::SOURCE_DETAILS
    )
}

pub(super) fn search_generation(method: &str, params: &Value) -> Option<u64> {
    if !matches!(
        method,
        wall_proto::rpc::WALLHAVEN_SEARCH
            | wall_proto::rpc::STEAM_SEARCH
            | wall_proto::rpc::SOURCE_LIST
    ) {
        return None;
    }
    params.get("generation").and_then(Value::as_u64).filter(|&g| g > 0)
}

pub(super) fn prune_stale_queued(jobs: &mut VecDeque<SourceRpcJob>, latest_gen: u64) -> Vec<u64> {
    let mut dropped = Vec::new();
    let mut kept = VecDeque::with_capacity(jobs.len());
    while let Some(job) = jobs.pop_front() {
        if job.generation.is_some_and(|g| g < latest_gen) {
            dropped.push(job.request_id);
        } else {
            kept.push_back(job);
        }
    }
    *jobs = kept;
    dropped
}

fn worker_loop(
    queue: &(Mutex<QueueState>, Condvar),
    latest_search_gen: &AtomicU64,
    cache_dir: &Path,
    remote_media: &RemoteMediaWorkers,
    wake_tx: &UnboundedSender<Wake>,
) {
    let (lock, cvar) = queue;
    loop {
        if wake_tx.is_closed() {
            break;
        }
        let job = {
            let mut state = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            while state.jobs.is_empty() && !state.closed {
                state = cvar.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if state.closed && state.jobs.is_empty() {
                break;
            }
            state.jobs.pop_front()
        };
        let Some(job) = job else {
            continue;
        };
        if job.generation.is_some_and(|g| g < latest_search_gen.load(Ordering::Acquire)) {
            send_superseded(wake_tx, job.request_id);
            continue;
        }

        let config = read_config_json();
        let outcome = execute_job(&job, &config, cache_dir, remote_media);
        if job.generation.is_some_and(|g| g < latest_search_gen.load(Ordering::Acquire)) {
            send_superseded(wake_tx, job.request_id);
            continue;
        }
        match outcome {
            Ok(result) => send_ok(wake_tx, job.request_id, result),
            Err(message) => {
                send_err(wake_tx, job.request_id, wall_proto::ErrorInfo { code: -1, message });
            }
        }
    }
}

fn execute_job(
    job: &SourceRpcJob,
    config: &Value,
    cache_dir: &Path,
    workers: &RemoteMediaWorkers,
) -> Result<Value, String> {
    match job.method.as_str() {
        wall_proto::rpc::WALLHAVEN_SEARCH => {
            wallhaven_search(&job.params, config, cache_dir, workers)
        }
        wall_proto::rpc::WALLHAVEN_COLLECTIONS => wallhaven_collections(config),
        wall_proto::rpc::STEAM_SEARCH => {
            steam_search(&job.params, config, &job.local_we_ids, cache_dir, workers)
        }
        wall_proto::rpc::SOURCE_LIST => {
            let source = job.params.get("source").and_then(Value::as_str).unwrap_or_default();
            list_catalog(source, &job.params, config, cache_dir, workers)
        }
        wall_proto::rpc::SOURCE_DETAILS => {
            let source = job.params.get("source").and_then(Value::as_str).unwrap_or_default();
            let id = job.params.get("id").and_then(Value::as_str).unwrap_or_default();
            if source == wall_proto::sources::Provider::Steam.key() {
                steam_details(id, config)
            } else {
                Err(format!("source.details unsupported for '{source}'"))
            }
        }
        other => Err(format!("unexpected async source rpc: {other}")),
    }
}

fn send_superseded(wake_tx: &UnboundedSender<Wake>, request_id: u64) {
    send_err(
        wake_tx,
        request_id,
        wall_proto::ErrorInfo { code: -32000, message: String::from("superseded") },
    );
}

#[cfg(test)]
#[path = "source_rpc_tests.rs"]
mod tests;
