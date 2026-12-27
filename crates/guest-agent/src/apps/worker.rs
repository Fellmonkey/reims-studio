//! User-channel app-jobs worker for the Aqua-session guest agent.
//!
//! One background task long-polls `/apps/poll`, executes one job at a
//! time on the blocking pool, remembers the result per job id and posts
//! it to `/apps/result`. Poll errors back off exponentially; shutdown
//! stops the loop cleanly and an in-flight job's result stays cached for
//! lease-redelivery replay.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::ShutdownHandle;
use crate::apps::backend::AppsBackend;
use crate::apps::cache::RecentResultCache;
use crate::apps::protocol::{
    JobOutcome, decode_user_job, encode_result_envelope, parse_job_envelope,
};
use crate::bridge::{AppResultStatus, BridgeClient};

/// Backoff before the first poll retry.
const POLL_BACKOFF_BASE: Duration = Duration::from_secs(2);
/// Upper bound of the poll retry backoff.
const POLL_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Worker knobs.
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// Long-poll agent name (1..=32 chars of `[A-Za-z0-9_-]`).
    pub agent: String,
    /// Long-poll wait in seconds.
    pub poll_wait_secs: u64,
    /// Optional persisted idempotency cache path.
    pub result_cache_path: Option<std::path::PathBuf>,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            agent: String::from("guest-agent"),
            poll_wait_secs: 25,
            result_cache_path: None,
        }
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Processes one polled user job body synchronously, returning the result
/// envelope to post. A cached result for the same job id is replayed
/// without executing the job again.
pub fn process_job_body(
    body: &[u8],
    backend: &dyn AppsBackend,
    cache: &mut RecentResultCache,
    now_ms: u64,
    cache_path: Option<&Path>,
) -> Option<String> {
    let inbound = parse_job_envelope(body).ok()?;
    if let Some(cached) = cache.get(&inbound.id, now_ms) {
        return Some(cached);
    }
    let (op, outcome) = match decode_user_job(&inbound) {
        Ok(job) => {
            let op = job.op_name();
            (op, backend.execute(&job))
        }
        Err(error) => (inbound.op.as_str(), JobOutcome::Failure(error)),
    };
    let encoded = encode_result_envelope(&inbound.id, op, &outcome);
    cache.insert(inbound.id, encoded.clone(), now_ms);
    if let Some(path) = cache_path {
        crate::apps::root::save_cache(cache, path);
    }
    Some(encoded)
}

/// Loads the persisted result cache or starts empty.
#[must_use]
pub fn load_result_cache(path: Option<&Path>) -> RecentResultCache {
    path.and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| RecentResultCache::load_json(&text))
        .unwrap_or_default()
}

async fn sleep_or_shutdown(duration: Duration, shutdown: &ShutdownHandle) -> bool {
    if shutdown.is_requested() {
        return true;
    }
    tokio::select! {
        _ = shutdown.wait() => true,
        _ = tokio::time::sleep(duration) => false,
    }
}

/// Runs the poll/execute/post loop until shutdown is requested.
pub async fn run_worker_until(
    client: BridgeClient,
    config: WorkerConfig,
    backend: Arc<dyn AppsBackend>,
    cache: Arc<Mutex<RecentResultCache>>,
    shutdown: ShutdownHandle,
) {
    let mut backoff = POLL_BACKOFF_BASE;
    loop {
        if shutdown.is_requested() {
            return;
        }
        let poll = client.longpoll_app_job(false, &config.agent, config.poll_wait_secs);
        let answer = tokio::select! {
            _ = shutdown.wait() => return,
            answer = poll => answer,
        };
        match answer {
            Ok(Some(body)) => {
                backoff = POLL_BACKOFF_BASE;
                let job_cache = Arc::clone(&cache);
                let job_backend = Arc::clone(&backend);
                let cache_path = config.result_cache_path.clone();
                let processed = tokio::task::spawn_blocking(move || {
                    let mut guard = job_cache
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    process_job_body(
                        &body,
                        job_backend.as_ref(),
                        &mut guard,
                        now_unix_ms(),
                        cache_path.as_deref(),
                    )
                })
                .await;
                let Ok(Some(result_body)) = processed else {
                    if sleep_or_shutdown(Duration::from_millis(500), &shutdown).await {
                        return;
                    }
                    continue;
                };
                match client.post_app_result(false, result_body.as_bytes()).await {
                    Ok(
                        AppResultStatus::Accepted
                        | AppResultStatus::AlreadyFinished
                        | AppResultStatus::UnknownJob,
                    ) => {}
                    Ok(AppResultStatus::Rejected(_)) => {
                        if sleep_or_shutdown(Duration::from_millis(500), &shutdown).await {
                            return;
                        }
                    }
                    Err(_) => {
                        if sleep_or_shutdown(backoff, &shutdown).await {
                            return;
                        }
                        backoff = (backoff * 2).min(POLL_BACKOFF_MAX);
                    }
                }
            }
            Ok(None) => {
                backoff = POLL_BACKOFF_BASE;
            }
            Err(_) => {
                if sleep_or_shutdown(backoff, &shutdown).await {
                    return;
                }
                backoff = (backoff * 2).min(POLL_BACKOFF_MAX);
            }
        }
    }
}

/// Spawns the user-channel worker task on the current runtime.
pub fn spawn_worker(
    client: BridgeClient,
    config: WorkerConfig,
    backend: Arc<dyn AppsBackend>,
    shutdown: ShutdownHandle,
) -> tokio::task::JoinHandle<()> {
    let cache = Arc::new(Mutex::new(load_result_cache(
        config.result_cache_path.as_deref(),
    )));
    tokio::spawn(run_worker_until(client, config, backend, cache, shutdown))
}
