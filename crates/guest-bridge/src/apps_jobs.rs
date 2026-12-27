//! Allowlisted app-jobs channels (`/apps/*` and `/apps/root/*`).
//!
//! Two independent in-memory job channels live in [`AppsJobService`]: the
//! user channel executed by the Aqua-session guest agent and the narrow
//! root channel executed by the package helper inside the root tools
//! daemon. The host enqueues validated jobs, the guest long-polls for one
//! job at a time, and posts exactly one result per job id with lease-based
//! redelivery and idempotent result acceptance. Queues and history are
//! memory-only and disappear with the bridge process.

mod args;
mod http;

pub(crate) use args::{is_uuid_v4_lower, validate_error_payload};
#[cfg(test)]
pub(crate) use http::parse_poll_query;
pub(crate) use http::{handle_poll, handle_result};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

/// Maximum accepted result body (`POST /apps/result` and the root path).
pub const MAX_APPS_RESULT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum serialized result object for every operation except `list_apps`.
pub const MAX_APPS_SMALL_RESULT_BYTES: usize = 64 * 1024;
/// Maximum serialized job body returned by a poll.
pub const MAX_APPS_JOB_BYTES: usize = 64 * 1024;
/// Maximum byte length of `error.message`.
pub const MAX_APPS_ERROR_MESSAGE_BYTES: usize = 1024;
/// Maximum compact byte length of `error.detail`.
pub const MAX_APPS_ERROR_DETAIL_BYTES: usize = 8 * 1024;
/// Maximum unfinished jobs per channel.
pub const MAX_APPS_PENDING_JOBS: usize = 16;
/// Maximum retained completed/expired history entries per channel.
pub const MAX_APPS_HISTORY: usize = 64;
/// History retention window in milliseconds (10 minutes).
pub const APPS_HISTORY_TTL_MS: u64 = 10 * 60 * 1000;
/// Upper bound of a job lease in milliseconds.
pub const APPS_MAX_LEASE_MS: u64 = 30_000;
/// Upper bound of a host-supplied job TTL in milliseconds.
pub const APPS_MAX_TTL_MS: u64 = 600_000;
/// Default long-poll wait in seconds.
pub const APPS_POLL_DEFAULT_WAIT_SECS: u64 = 25;
/// Maximum long-poll wait in seconds.
pub const APPS_POLL_MAX_WAIT_SECS: u64 = 30;
/// Minimum long-poll wait in seconds.
pub const APPS_POLL_MIN_WAIT_SECS: u64 = 1;

/// Which executor a job channel belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppsChannel {
    /// Aqua-session guest agent (`/apps/poll`, `/apps/result`).
    User,
    /// Root package helper inside the tools daemon (`/apps/root/*`).
    Root,
}

/// Allowlisted app operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppOp {
    /// Enumerate installed `.app` bundles.
    ListApps,
    /// Launch an app by bundle id or path.
    Launch,
    /// Install a staged `.dmg` or `.app` on the user channel.
    Install,
    /// Install a staged `.pkg` on the root channel.
    InstallPkg,
    /// Move a managed app bundle to the Trash.
    Uninstall,
    /// Raise an app window.
    RaiseWindow,
    /// Resize and reposition an app window.
    ResizeWindow,
    /// Report free space and APFS trim support.
    ShrinkPreflight,
    /// Trim free APFS blocks on the data volume.
    Shrink,
}

impl AppOp {
    /// Wire spelling of this operation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListApps => "list_apps",
            Self::Launch => "launch",
            Self::Install => "install",
            Self::InstallPkg => "install_pkg",
            Self::Uninstall => "uninstall",
            Self::RaiseWindow => "raise_window",
            Self::ResizeWindow => "resize_window",
            Self::ShrinkPreflight => "shrink_preflight",
            Self::Shrink => "shrink",
        }
    }

    /// Whether this operation is allowed on `channel`.
    #[must_use]
    pub fn is_allowed_on(self, channel: AppsChannel) -> bool {
        match channel {
            AppsChannel::User => self != Self::InstallPkg,
            AppsChannel::Root => self == Self::InstallPkg,
        }
    }

    /// Default host TTL in milliseconds from the protocol table.
    #[must_use]
    pub fn default_ttl_ms(self) -> u64 {
        match self {
            Self::ListApps | Self::Launch | Self::ShrinkPreflight => 15_000,
            Self::Install => 300_000,
            Self::InstallPkg => 600_000,
            Self::Uninstall => 60_000,
            Self::RaiseWindow => 10_000,
            Self::ResizeWindow => 5_000,
            Self::Shrink => 120_000,
        }
    }
}

/// Guest error codes from the app-jobs protocol table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AppErrorCode {
    /// An app slice is incompatible with the x86_64 guest.
    UnsupportedArch,
    /// A staged or target path failed validation.
    InvalidPath,
    /// A staged file hash did not match the host-recorded hash.
    HashMismatch,
    /// A bundle or disk image had no usable `.app`.
    InvalidBundle,
    /// A requested app, bundle, window or file was not found.
    NotFound,
    /// An app would be overwritten with `replace=false`.
    AlreadyExists,
    /// An uninstall target is not managed by the host registry.
    NotManaged,
    /// Administrator rights or the package helper are required.
    NeedsElevation,
    /// Accessibility permission is required for the window operation.
    NeedsAccessibility,
    /// No Aqua session is available in the guest.
    NoAquaSession,
    /// A guest-side operation exceeded its own timeout.
    Timeout,
    /// The resource is busy with another guest operation.
    Busy,
    /// A file, tree or result exceeded its size limit.
    TooLarge,
    /// The operation is not supported by this agent or OS.
    Unsupported,
    /// Any other guest failure.
    Failed,
}

impl AppErrorCode {
    /// Wire spelling of this code.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedArch => "UnsupportedArch",
            Self::InvalidPath => "InvalidPath",
            Self::HashMismatch => "HashMismatch",
            Self::InvalidBundle => "InvalidBundle",
            Self::NotFound => "NotFound",
            Self::AlreadyExists => "AlreadyExists",
            Self::NotManaged => "NotManaged",
            Self::NeedsElevation => "NeedsElevation",
            Self::NeedsAccessibility => "NeedsAccessibility",
            Self::NoAquaSession => "NoAquaSession",
            Self::Timeout => "Timeout",
            Self::Busy => "Busy",
            Self::TooLarge => "TooLarge",
            Self::Unsupported => "Unsupported",
            Self::Failed => "Failed",
        }
    }
}

/// Guest error payload of a failed job result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppErrorPayload {
    /// Error code from the protocol table.
    pub code: AppErrorCode,
    /// Sanitized English message, 1..=1024 bytes.
    pub message: String,
    /// Optional structured detail object, at most 8 KiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl AppErrorPayload {
    /// Creates an error payload without detail.
    #[must_use]
    pub fn new(code: AppErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }

    /// Adds a detail object to the payload.
    #[must_use]
    pub fn with_detail(mut self, detail: Value) -> Self {
        self.detail = Some(detail);
        self
    }
}

/// Outcome of one finished job.
#[derive(Debug, Clone, PartialEq)]
pub enum AppJobOutcome {
    /// The guest reported `ok:true` with a result object.
    Success {
        /// Result object from the guest.
        result: Value,
    },
    /// The guest reported `ok:false` with a protocol error.
    Failure {
        /// Guest error payload.
        error: AppErrorPayload,
    },
}

/// One job as delivered by `GET /apps/poll` or `GET /apps/root/poll`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppJobEnvelope {
    /// Schema version (`1`).
    pub v: u32,
    /// Job UUID v4 (lowercase).
    pub id: String,
    /// Allowed operation.
    pub op: AppOp,
    /// Operation-specific argument object.
    pub args: Value,
    /// Job lifetime from creation, milliseconds.
    pub ttl_ms: u64,
    /// Lease duration after delivery, milliseconds.
    pub lease_ms: u64,
    /// Host creation time, Unix milliseconds.
    pub created_ms: u64,
}

/// Failure of [`AppsJobService::enqueue`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnqueueError {
    /// The operation is not in the channel's allowlist.
    #[error("operation not allowed on this channel: {0}")]
    UnsupportedOp(String),
    /// The argument object failed schema validation.
    #[error("invalid job arguments: {0}")]
    InvalidArgs(String),
    /// The channel already has the maximum number of unfinished jobs.
    #[error("apps job channel is busy")]
    Busy,
}

/// Failure of [`AppsJobService::wait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WaitError {
    /// The job id is unknown or belongs to another channel.
    #[error("unknown job")]
    UnknownJob,
    /// The job did not finish before the wait or TTL deadline.
    #[error("job timed out")]
    Timeout,
}

/// Result of one long-poll attempt.
#[derive(Debug, Clone, PartialEq)]
pub enum PollOutcome {
    /// One job is being delivered.
    Job(AppJobEnvelope),
    /// The wait expired without a deliverable job.
    None,
}

/// Result of `POST /apps/result` body processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// First result accepted.
    Accepted,
    /// The identical result body was posted again.
    Duplicate,
    /// A different result body arrived for an already finished job.
    AlreadyFinished,
    /// The job id is unknown, expired or belongs to another channel.
    UnknownJob,
    /// The envelope or one of its fields is invalid.
    Invalid(&'static str),
    /// The result body exceeded the 4 MiB cap.
    TooLarge,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn splitmix64(mut state: u64) -> u64 {
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut value = state;
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// Generates a lowercase UUID v4 from time, pid and a process-wide counter.
fn new_job_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_nanos()).unwrap_or(0));
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state =
        (nanos ^ (u64::from(std::process::id()) << 21) ^ count.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            | 1;
    let mut bytes = [0_u8; 16];
    for chunk in bytes.chunks_mut(8) {
        state = splitmix64(state);
        chunk.copy_from_slice(&state.to_be_bytes());
    }
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[derive(Debug, Clone)]
struct JobRecord {
    id: String,
    op: AppOp,
    args: Value,
    ttl_ms: u64,
    lease_ms: u64,
    created_ms: u64,
    delivered: bool,
    lease_until_ms: u64,
}

impl JobRecord {
    fn envelope(&self) -> AppJobEnvelope {
        AppJobEnvelope {
            v: 1,
            id: self.id.clone(),
            op: self.op,
            args: self.args.clone(),
            ttl_ms: self.ttl_ms,
            lease_ms: self.lease_ms,
            created_ms: self.created_ms,
        }
    }

    fn expires_at_ms(&self) -> u64 {
        self.created_ms.saturating_add(self.ttl_ms)
    }
}

#[derive(Debug, Clone)]
struct HistoryRecord {
    id: String,
    /// `None` marks an expired (timed out) job.
    outcome: Option<AppJobOutcome>,
    canonical: Option<String>,
    finished_ms: u64,
}

#[derive(Debug, Default)]
struct ChannelState {
    queue: VecDeque<JobRecord>,
    history: VecDeque<HistoryRecord>,
}

#[derive(Debug, Default)]
struct Channels {
    user: ChannelState,
    root: ChannelState,
}

impl Channels {
    fn channel(&self, channel: AppsChannel) -> &ChannelState {
        match channel {
            AppsChannel::User => &self.user,
            AppsChannel::Root => &self.root,
        }
    }

    fn channel_mut(&mut self, channel: AppsChannel) -> &mut ChannelState {
        match channel {
            AppsChannel::User => &mut self.user,
            AppsChannel::Root => &mut self.root,
        }
    }
}

struct ServiceInner {
    channels: Mutex<Channels>,
    notify: Notify,
}

/// Host-side app-jobs service. Clones share one queue set; create a fresh
/// instance per bridge session so a bridge restart starts with empty
/// queues.
#[derive(Clone)]
pub struct AppsJobService {
    inner: Arc<ServiceInner>,
}

impl std::fmt::Debug for AppsJobService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AppsJobService")
    }
}

impl Default for AppsJobService {
    fn default() -> Self {
        Self::new()
    }
}

impl AppsJobService {
    /// Creates an empty service with both channels idle.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ServiceInner {
                channels: Mutex::new(Channels::default()),
                notify: Notify::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Channels> {
        self.inner
            .channels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drops every queued job, lease and history entry and wakes waiting
    /// hosts and pollers so they observe an empty service.
    pub fn reset(&self) {
        {
            let mut guard = self.lock();
            *guard = Channels::default();
        }
        self.inner.notify.notify_waiters();
    }

    /// Number of unfinished jobs (queued plus delivered) on `channel`.
    #[must_use]
    pub fn pending_jobs(&self, channel: AppsChannel) -> usize {
        self.lock().channel(channel).queue.len()
    }

    /// Number of retained history entries on `channel`.
    #[must_use]
    pub fn history_len(&self, channel: AppsChannel) -> usize {
        self.lock().channel(channel).history.len()
    }

    /// Enqueues one validated job with the current host clock.
    ///
    /// # Errors
    ///
    /// Returns [`EnqueueError`] for a disallowed operation, invalid
    /// arguments or a full channel queue.
    pub fn enqueue(
        &self,
        channel: AppsChannel,
        op: AppOp,
        args: Value,
        ttl_ms: Option<u64>,
    ) -> Result<String, EnqueueError> {
        self.enqueue_at(channel, op, args, ttl_ms, now_unix_ms())
    }

    /// Enqueues one validated job at an explicit clock instant.
    ///
    /// # Errors
    ///
    /// Returns [`EnqueueError`] for a disallowed operation, invalid
    /// arguments or a full channel queue.
    pub fn enqueue_at(
        &self,
        channel: AppsChannel,
        op: AppOp,
        args: Value,
        ttl_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<String, EnqueueError> {
        if !op.is_allowed_on(channel) {
            return Err(EnqueueError::UnsupportedOp(op.as_str().to_owned()));
        }
        args::validate_args(op, &args).map_err(|error| EnqueueError::InvalidArgs(error.0))?;
        let ttl_ms = match ttl_ms {
            Some(ttl) if (1..=APPS_MAX_TTL_MS).contains(&ttl) => ttl,
            Some(_) => {
                return Err(EnqueueError::InvalidArgs(String::from(
                    "ttl_ms out of range",
                )));
            }
            None => op.default_ttl_ms(),
        };
        let lease_ms = ttl_ms.min(APPS_MAX_LEASE_MS);
        let mut guard = self.lock();
        let changed = purge_locked(&mut guard, now_ms);
        let mut id = new_job_id();
        while guard.channel(channel).queue.iter().any(|job| job.id == id)
            || guard
                .channel(channel)
                .history
                .iter()
                .any(|entry| entry.id == id)
        {
            id = new_job_id();
        }
        if guard.channel(channel).queue.len() >= MAX_APPS_PENDING_JOBS {
            drop(guard);
            if changed {
                self.inner.notify.notify_waiters();
            }
            return Err(EnqueueError::Busy);
        }
        let record = JobRecord {
            id: id.clone(),
            op,
            args,
            ttl_ms,
            lease_ms,
            created_ms: now_ms,
            delivered: false,
            lease_until_ms: 0,
        };
        if serde_json::to_vec(&record.envelope())
            .map_or(true, |bytes| bytes.len() > MAX_APPS_JOB_BYTES)
        {
            drop(guard);
            if changed {
                self.inner.notify.notify_waiters();
            }
            return Err(EnqueueError::InvalidArgs(String::from(
                "serialized job exceeds 64 KiB",
            )));
        }
        guard.channel_mut(channel).queue.push_back(record);
        drop(guard);
        self.inner.notify.notify_waiters();
        Ok(id)
    }

    /// One non-blocking poll at the current host clock.
    #[must_use]
    pub fn poll_ready(&self, channel: AppsChannel) -> Option<AppJobEnvelope> {
        self.poll_ready_at(channel, now_unix_ms())
    }

    /// One non-blocking poll at an explicit clock instant.
    #[must_use]
    pub fn poll_ready_at(&self, channel: AppsChannel, now_ms: u64) -> Option<AppJobEnvelope> {
        let (job, changed) = {
            let mut guard = self.lock();
            let changed = purge_locked(&mut guard, now_ms);
            let job = poll_ready_locked(&mut guard, channel, now_ms);
            (job, changed)
        };
        if changed || job.is_some() {
            self.inner.notify.notify_waiters();
        }
        job
    }

    /// Long-polls `channel` for up to `wait`; returns the first deliverable
    /// job or [`PollOutcome::None`] when the wait expires.
    pub async fn poll(&self, channel: AppsChannel, wait: Duration) -> PollOutcome {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let now_ms = now_unix_ms();
            let (job, changed, wake_ms) = {
                let mut guard = self.lock();
                let changed = purge_locked(&mut guard, now_ms);
                let job = poll_ready_locked(&mut guard, channel, now_ms);
                let wake_ms = head_wait_remaining_ms(&guard, channel, now_ms);
                (job, changed, wake_ms)
            };
            if let Some(job) = job {
                if changed {
                    self.inner.notify.notify_waiters();
                }
                return PollOutcome::Job(job);
            }
            if changed {
                self.inner.notify.notify_waiters();
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return PollOutcome::None;
            }
            let mut wake_at = deadline;
            if let Some(remaining) = wake_ms {
                wake_at = wake_at.min(now + Duration::from_millis(remaining.max(1)));
            }
            let _ = tokio::time::timeout_at(wake_at, notified).await;
        }
    }

    /// Waits up to `timeout` for the job `id` on `channel` to finish.
    ///
    /// # Errors
    ///
    /// Returns [`WaitError::UnknownJob`] for an unknown id or a job in the
    /// other channel and [`WaitError::Timeout`] when the job's TTL or the
    /// wait deadline expires first.
    pub async fn wait(
        &self,
        channel: AppsChannel,
        id: &str,
        timeout: Duration,
    ) -> Result<AppJobOutcome, WaitError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let now_ms = now_unix_ms();
            let lookup = {
                let mut guard = self.lock();
                let changed = purge_locked(&mut guard, now_ms);
                let channel_state = guard.channel(channel);
                let outcome = if let Some(entry) = channel_state.history.iter().find(|e| e.id == id)
                {
                    Some(OutcomeLookup::Finished(entry.outcome.clone()))
                } else {
                    channel_state
                        .queue
                        .iter()
                        .find(|job| job.id == id)
                        .map(|job| {
                            OutcomeLookup::Pending(job.expires_at_ms().saturating_sub(now_ms))
                        })
                };
                (changed, outcome)
            };
            let (changed, outcome) = lookup;
            if changed {
                self.inner.notify.notify_waiters();
            }
            match outcome {
                Some(OutcomeLookup::Finished(Some(outcome))) => return Ok(outcome),
                Some(OutcomeLookup::Finished(None)) => return Err(WaitError::Timeout),
                None => return Err(WaitError::UnknownJob),
                Some(OutcomeLookup::Pending(remaining_ttl_ms)) => {
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        return Err(WaitError::Timeout);
                    }
                    let wake_at = deadline
                        .min(now + Duration::from_millis(remaining_ttl_ms.saturating_add(1)));
                    let _ = tokio::time::timeout_at(wake_at, notified).await;
                }
            }
        }
    }

    /// Parses and applies one result body posted on `channel` at the
    /// current host clock.
    pub fn submit_result_json(&self, channel: AppsChannel, body: &[u8]) -> SubmitOutcome {
        self.submit_result_json_at(channel, body, now_unix_ms())
    }

    /// Parses and applies one result body posted on `channel` at an
    /// explicit clock instant.
    pub fn submit_result_json_at(
        &self,
        channel: AppsChannel,
        body: &[u8],
        now_ms: u64,
    ) -> SubmitOutcome {
        if body.len() > MAX_APPS_RESULT_BYTES {
            return SubmitOutcome::TooLarge;
        }
        let parsed = match parse_result_envelope(channel, body) {
            Ok(parsed) => parsed,
            Err(outcome) => return outcome,
        };
        let mut guard = self.lock();
        let changed = purge_locked(&mut guard, now_ms);
        let op = guard
            .channel(channel)
            .queue
            .iter()
            .find(|job| job.id == parsed.id)
            .map(|job| job.op);
        if let Some(op) = op {
            if !result_matches_op(channel, op, &parsed.outcome) {
                drop(guard);
                if changed {
                    self.inner.notify.notify_waiters();
                }
                return SubmitOutcome::Invalid("result violates operation limits");
            }
            let channel_state = guard.channel_mut(channel);
            if let Some(index) = channel_state
                .queue
                .iter()
                .position(|job| job.id == parsed.id)
            {
                channel_state.queue.remove(index);
            }
            channel_state.history.push_back(HistoryRecord {
                id: parsed.id,
                outcome: Some(parsed.outcome),
                canonical: Some(parsed.canonical),
                finished_ms: now_ms,
            });
            cap_history(channel_state);
            drop(guard);
            self.inner.notify.notify_waiters();
            return SubmitOutcome::Accepted;
        }
        let outcome = match guard
            .channel(channel)
            .history
            .iter()
            .find(|e| e.id == parsed.id)
        {
            Some(entry) if entry.outcome.is_some() => {
                if entry.canonical.as_deref() == Some(parsed.canonical.as_str()) {
                    SubmitOutcome::Duplicate
                } else {
                    SubmitOutcome::AlreadyFinished
                }
            }
            _ => SubmitOutcome::UnknownJob,
        };
        drop(guard);
        if changed {
            self.inner.notify.notify_waiters();
        }
        outcome
    }
}

enum OutcomeLookup {
    Finished(Option<AppJobOutcome>),
    Pending(u64),
}

fn channel_state_mut(channels: &mut Channels, channel: AppsChannel) -> &mut ChannelState {
    channels.channel_mut(channel)
}

fn purge_locked(channels: &mut Channels, now_ms: u64) -> bool {
    let mut changed = false;
    for channel in [AppsChannel::User, AppsChannel::Root] {
        let state = channel_state_mut(channels, channel);
        let before_history = state.history.len();
        state
            .history
            .retain(|entry| now_ms.saturating_sub(entry.finished_ms) <= APPS_HISTORY_TTL_MS);
        changed |= state.history.len() != before_history;
        let mut kept = VecDeque::with_capacity(state.queue.len());
        while let Some(job) = state.queue.pop_front() {
            if now_ms >= job.expires_at_ms() {
                state.history.push_back(HistoryRecord {
                    id: job.id,
                    outcome: None,
                    canonical: None,
                    finished_ms: now_ms,
                });
                changed = true;
            } else {
                kept.push_back(job);
            }
        }
        state.queue = kept;
        if cap_history(state) {
            changed = true;
        }
    }
    changed
}

fn cap_history(state: &mut ChannelState) -> bool {
    let mut changed = false;
    while state.history.len() > MAX_APPS_HISTORY {
        state.history.pop_front();
        changed = true;
    }
    changed
}

fn poll_ready_locked(
    channels: &mut Channels,
    channel: AppsChannel,
    now_ms: u64,
) -> Option<AppJobEnvelope> {
    let state = channels.channel_mut(channel);
    let head = state.queue.front_mut()?;
    if head.delivered && now_ms < head.lease_until_ms {
        return None;
    }
    head.delivered = true;
    head.lease_until_ms = now_ms.saturating_add(head.lease_ms);
    Some(head.envelope())
}

fn head_wait_remaining_ms(channels: &Channels, channel: AppsChannel, now_ms: u64) -> Option<u64> {
    let head = channels.channel(channel).queue.front()?;
    let expiry = head.expires_at_ms();
    let until = if head.delivered && head.lease_until_ms > now_ms {
        head.lease_until_ms.min(expiry)
    } else {
        expiry
    };
    until.checked_sub(now_ms)
}

struct ParsedResult {
    id: String,
    outcome: AppJobOutcome,
    canonical: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResultEnvelope {
    v: u32,
    id: String,
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<AppErrorPayload>,
}

fn canonical_result_json(id: &str, outcome: &AppJobOutcome) -> String {
    let value = match outcome {
        AppJobOutcome::Success { result } => serde_json::json!({
            "v": 1,
            "id": id,
            "ok": true,
            "result": result,
        }),
        AppJobOutcome::Failure { error } => {
            let mut error_value = serde_json::json!({
                "code": error.code,
                "message": error.message,
            });
            if let Some(detail) = &error.detail
                && let Some(object) = error_value.as_object_mut()
            {
                object.insert(String::from("detail"), detail.clone());
            }
            serde_json::json!({
                "v": 1,
                "id": id,
                "ok": false,
                "error": error_value,
            })
        }
    };
    serde_json::to_string(&value).unwrap_or_default()
}

fn parse_result_envelope(
    _channel: AppsChannel,
    body: &[u8],
) -> Result<ParsedResult, SubmitOutcome> {
    let raw: RawResultEnvelope = match serde_json::from_slice(body) {
        Ok(raw) => raw,
        Err(_) => return Err(SubmitOutcome::Invalid("bad json")),
    };
    if raw.v != 1 {
        return Err(SubmitOutcome::Invalid("invalid envelope"));
    }
    if !is_uuid_v4_lower(&raw.id) {
        return Err(SubmitOutcome::Invalid("invalid job id"));
    }
    let outcome = if raw.ok {
        if raw.error.is_some() {
            return Err(SubmitOutcome::Invalid("invalid result envelope"));
        }
        let Some(result) = raw.result else {
            return Err(SubmitOutcome::Invalid("missing result"));
        };
        if !result.is_object() {
            return Err(SubmitOutcome::Invalid("result must be an object"));
        }
        AppJobOutcome::Success { result }
    } else {
        if raw.result.is_some() {
            return Err(SubmitOutcome::Invalid("invalid result envelope"));
        }
        let Some(error) = raw.error else {
            return Err(SubmitOutcome::Invalid("missing error"));
        };
        if !validate_error_payload(error.code, &error.message, error.detail.as_ref()) {
            return Err(SubmitOutcome::Invalid("invalid error payload"));
        }
        AppJobOutcome::Failure { error }
    };
    let canonical = canonical_result_json(&raw.id, &outcome);
    Ok(ParsedResult {
        id: raw.id,
        outcome,
        canonical,
    })
}

fn result_matches_op(channel: AppsChannel, op: AppOp, outcome: &AppJobOutcome) -> bool {
    let AppJobOutcome::Success { result } = outcome else {
        return true;
    };
    if channel == AppsChannel::Root
        && result.get("elevation").and_then(Value::as_str) != Some("root_helper")
    {
        return false;
    }
    let limit = if op == AppOp::ListApps {
        MAX_APPS_RESULT_BYTES
    } else {
        MAX_APPS_SMALL_RESULT_BYTES
    };
    serde_json::to_vec(result).is_ok_and(|bytes| bytes.len() <= limit)
}

impl PollOutcome {
    /// The delivered job, if any.
    #[must_use]
    pub fn job(self) -> Option<AppJobEnvelope> {
        match self {
            Self::Job(job) => Some(job),
            Self::None => None,
        }
    }
}
