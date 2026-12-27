//! Host-side client for the guest bridge's allowlisted app-jobs channels.
//!
//! Wraps [`AppsJobService`] with typed argument builders that serialize
//! exactly the protocol schema and a submit/wait pair that maps enqueue,
//! wait and guest errors into one host error type. No launcher state or
//! UI dependencies live here.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "host-side app jobs client consumed by the Apps library and update actions"
    )
)]

use std::time::Duration;

use reims_guest_bridge::{
    AppErrorCode, AppJobOutcome, AppOp, AppsChannel, AppsJobService, EnqueueError, WaitError,
};
use serde_json::{Value, json};

/// Timeout added on top of a job's TTL when waiting for its result.
pub(crate) const WAIT_GRACE_MS: u64 = 2_000;
/// Hard ceiling for a single host-side wait (largest TTL plus grace).
pub(crate) const MAX_WAIT_TIMEOUT: Duration = Duration::from_millis(600_000 + WAIT_GRACE_MS);

/// Host-side app-jobs failure.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AppsClientError {
    /// The request arguments failed the protocol schema.
    InvalidArgs(String),
    /// The channel already has the maximum pending jobs.
    Busy,
    /// The operation is not in the channel's allowlist.
    Unsupported(String),
    /// The job did not finish before its deadline.
    Timeout,
    /// The job id is unknown.
    UnknownJob,
    /// The guest reported a protocol error.
    Guest {
        /// Guest error code.
        code: AppErrorCode,
        /// Sanitized guest message.
        message: String,
        /// Optional guest detail object.
        detail: Option<Value>,
    },
}

impl std::fmt::Display for AppsClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidArgs(reason) => write!(formatter, "invalid app job arguments: {reason}"),
            Self::Busy => formatter.write_str("app job channel is busy"),
            Self::Unsupported(op) => write!(formatter, "unsupported app operation: {op}"),
            Self::Timeout => formatter.write_str("app job timed out"),
            Self::UnknownJob => formatter.write_str("unknown app job"),
            Self::Guest { code, message, .. } => write!(formatter, "{}: {message}", code.as_str()),
        }
    }
}

impl From<EnqueueError> for AppsClientError {
    fn from(error: EnqueueError) -> Self {
        match error {
            EnqueueError::UnsupportedOp(op) => Self::Unsupported(op),
            EnqueueError::InvalidArgs(reason) => Self::InvalidArgs(reason),
            EnqueueError::Busy => Self::Busy,
        }
    }
}

/// Handle to one enqueued job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppsJobReceipt {
    /// Job UUID v4 assigned by the service.
    pub id: String,
    /// Channel the job was queued on.
    pub channel: AppsChannel,
    /// Operation name.
    pub op: AppOp,
    /// Host-side TTL in milliseconds.
    pub ttl_ms: u64,
}

impl AppsJobReceipt {
    /// Default wait budget for this receipt: its TTL plus a grace window.
    #[must_use]
    pub fn wait_timeout(&self) -> Duration {
        Duration::from_millis(self.ttl_ms.saturating_add(WAIT_GRACE_MS)).min(MAX_WAIT_TIMEOUT)
    }
}

/// Argument builders matching the frozen wire schemas.
pub(crate) fn list_apps_args(
    with_icons: bool,
    icon_size: Option<u32>,
    max_icons: Option<u32>,
    bundles: Option<Vec<String>>,
) -> Value {
    let mut object = serde_json::Map::new();
    object.insert(String::from("with_icons"), Value::Bool(with_icons));
    if let Some(size) = icon_size {
        object.insert(String::from("icon_size"), json!(size));
    }
    if let Some(max) = max_icons {
        object.insert(String::from("max_icons"), json!(max));
    }
    if let Some(bundles) = bundles {
        object.insert(String::from("bundles"), json!(bundles));
    }
    Value::Object(object)
}

/// `launch` arguments for a bundle identifier.
pub(crate) fn launch_bundle_args(bundle: &str) -> Value {
    json!({"bundle": bundle})
}

/// `launch` arguments for an absolute `.app` path.
pub(crate) fn launch_path_args(path: &str) -> Value {
    json!({"path": path})
}

/// `install` arguments for a staged `.dmg` or `.app`.
pub(crate) fn install_args(path: &str, kind: &str, sha256: &str, replace: bool) -> Value {
    json!({
        "path": path,
        "kind": kind,
        "sha256": sha256,
        "replace": replace,
    })
}

/// `install_pkg` arguments for the root channel.
pub(crate) fn install_pkg_args(path: &str, sha256: &str, replace: bool) -> Value {
    json!({
        "path": path,
        "sha256": sha256,
        "replace": replace,
    })
}

/// `uninstall` arguments.
pub(crate) fn uninstall_args(bundle: &str) -> Value {
    json!({"bundle": bundle})
}

/// `raise_window` arguments.
pub(crate) fn raise_window_args(pid: i32, window_id: Option<u32>) -> Value {
    match window_id {
        Some(window_id) => json!({"pid": pid, "window_id": window_id}),
        None => json!({"pid": pid}),
    }
}

/// `resize_window` arguments.
pub(crate) fn resize_window_args(
    pid: i32,
    window_id: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Value {
    json!({
        "pid": pid,
        "window_id": window_id,
        "x": x,
        "y": y,
        "w": w,
        "h": h,
    })
}

/// Builds the synchronous focus-activation handler that enqueues the guest
/// `raise_window` job on the user channel without waiting for its result.
pub(crate) fn raise_window_handler(
    service: AppsJobService,
) -> crate::stream_engine::engine::RaiseWindowHandler {
    std::sync::Arc::new(move |pid, window_id| {
        let _ = AppsJobClient::new(service.clone()).submit(
            AppsChannel::User,
            AppOp::RaiseWindow,
            raise_window_args(pid, Some(window_id)),
        );
    })
}

/// Client over one shared [`AppsJobService`].
#[derive(Debug, Clone)]
pub(crate) struct AppsJobClient {
    service: AppsJobService,
}

impl AppsJobClient {
    /// Wraps the service attached to a bridge session.
    #[must_use]
    pub fn new(service: AppsJobService) -> Self {
        Self { service }
    }

    /// The underlying service handle.
    #[must_use]
    pub fn service(&self) -> AppsJobService {
        self.service.clone()
    }

    /// Enqueues a job with the operation's default TTL.
    ///
    /// # Errors
    ///
    /// Maps [`EnqueueError`] into [`AppsClientError`].
    pub fn submit(
        &self,
        channel: AppsChannel,
        op: AppOp,
        args: Value,
    ) -> Result<AppsJobReceipt, AppsClientError> {
        self.submit_with_ttl(channel, op, args, None)
    }

    /// Enqueues a job with an explicit TTL override.
    ///
    /// # Errors
    ///
    /// Maps [`EnqueueError`] into [`AppsClientError`].
    pub fn submit_with_ttl(
        &self,
        channel: AppsChannel,
        op: AppOp,
        args: Value,
        ttl_ms: Option<u64>,
    ) -> Result<AppsJobReceipt, AppsClientError> {
        let ttl_ms = ttl_ms.unwrap_or_else(|| op.default_ttl_ms());
        let id = self.service.enqueue(channel, op, args, Some(ttl_ms))?;
        Ok(AppsJobReceipt {
            id,
            channel,
            op,
            ttl_ms,
        })
    }

    /// Waits up to `timeout` for a job's result value.
    ///
    /// # Errors
    ///
    /// Returns [`AppsClientError::Timeout`] or [`AppsClientError::UnknownJob`]
    /// for host-side wait outcomes and [`AppsClientError::Guest`] for a guest
    /// protocol error.
    pub async fn wait(
        &self,
        receipt: &AppsJobReceipt,
        timeout: Duration,
    ) -> Result<Value, AppsClientError> {
        let clamped = timeout.min(MAX_WAIT_TIMEOUT);
        match self
            .service
            .wait(receipt.channel, &receipt.id, clamped)
            .await
        {
            Ok(AppJobOutcome::Success { result }) => Ok(result),
            Ok(AppJobOutcome::Failure { error }) => Err(AppsClientError::Guest {
                code: error.code,
                message: error.message,
                detail: error.detail,
            }),
            Err(WaitError::Timeout) => Err(AppsClientError::Timeout),
            Err(WaitError::UnknownJob) => Err(AppsClientError::UnknownJob),
        }
    }

    /// Submits and waits using the job's default TTL plus a grace window.
    ///
    /// # Errors
    ///
    /// Returns the submission or wait error.
    pub async fn submit_and_wait(
        &self,
        channel: AppsChannel,
        op: AppOp,
        args: Value,
    ) -> Result<Value, AppsClientError> {
        let receipt = self.submit(channel, op, args)?;
        self.wait(&receipt, receipt.wait_timeout()).await
    }

    /// Enqueues `list_apps` on the user channel.
    ///
    /// # Errors
    ///
    /// Maps enqueue validation failures.
    pub fn submit_list_apps(
        &self,
        with_icons: bool,
        max_icons: Option<u32>,
        bundles: Option<Vec<String>>,
    ) -> Result<AppsJobReceipt, AppsClientError> {
        self.submit(
            AppsChannel::User,
            AppOp::ListApps,
            list_apps_args(with_icons, Some(256), max_icons, bundles),
        )
    }

    /// Enqueues `launch` by bundle identifier on the user channel.
    ///
    /// # Errors
    ///
    /// Maps enqueue validation failures.
    pub fn submit_launch_bundle(&self, bundle: &str) -> Result<AppsJobReceipt, AppsClientError> {
        self.submit(AppsChannel::User, AppOp::Launch, launch_bundle_args(bundle))
    }

    /// Enqueues `launch` by absolute path on the user channel.
    ///
    /// # Errors
    ///
    /// Maps enqueue validation failures.
    pub fn submit_launch_path(&self, path: &str) -> Result<AppsJobReceipt, AppsClientError> {
        self.submit(AppsChannel::User, AppOp::Launch, launch_path_args(path))
    }

    /// Enqueues `install` for a staged `.dmg`/`.app` on the user channel.
    ///
    /// # Errors
    ///
    /// Maps enqueue validation failures.
    pub fn submit_install(
        &self,
        path: &str,
        kind: &str,
        sha256: &str,
        replace: bool,
    ) -> Result<AppsJobReceipt, AppsClientError> {
        self.submit(
            AppsChannel::User,
            AppOp::Install,
            install_args(path, kind, sha256, replace),
        )
    }

    /// Enqueues `install_pkg` on the root channel.
    ///
    /// # Errors
    ///
    /// Maps enqueue validation failures.
    pub fn submit_install_pkg(
        &self,
        path: &str,
        sha256: &str,
        replace: bool,
    ) -> Result<AppsJobReceipt, AppsClientError> {
        self.submit(
            AppsChannel::Root,
            AppOp::InstallPkg,
            install_pkg_args(path, sha256, replace),
        )
    }

    /// Enqueues `uninstall` on the user channel.
    ///
    /// # Errors
    ///
    /// Maps enqueue validation failures.
    pub fn submit_uninstall(&self, bundle: &str) -> Result<AppsJobReceipt, AppsClientError> {
        self.submit(AppsChannel::User, AppOp::Uninstall, uninstall_args(bundle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reims_guest_bridge::AppErrorPayload;

    const UUID_A: &str = "6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70";

    #[test]
    fn argument_builders_match_the_wire_schema() {
        assert_eq!(
            list_apps_args(
                true,
                Some(256),
                Some(48),
                Some(vec![String::from("com.apple.Safari")])
            ),
            json!({
                "with_icons": true,
                "icon_size": 256,
                "max_icons": 48,
                "bundles": ["com.apple.Safari"],
            })
        );
        assert_eq!(
            list_apps_args(false, None, None, None),
            json!({"with_icons": false})
        );
        assert_eq!(
            launch_bundle_args("com.apple.Safari"),
            json!({"bundle": "com.apple.Safari"})
        );
        assert_eq!(
            launch_path_args("/Applications/Foo.app"),
            json!({"path": "/Applications/Foo.app"})
        );
        assert_eq!(
            install_args(".apps-inbox/x/Foo.dmg", "dmg", "a", false),
            json!({"path": ".apps-inbox/x/Foo.dmg", "kind": "dmg", "sha256": "a", "replace": false})
        );
        assert_eq!(
            install_pkg_args(".apps-inbox/x/Foo.pkg", "b", true),
            json!({"path": ".apps-inbox/x/Foo.pkg", "sha256": "b", "replace": true})
        );
        assert_eq!(
            uninstall_args("com.example.Foo"),
            json!({"bundle": "com.example.Foo"})
        );
        assert_eq!(raise_window_args(412, None), json!({"pid": 412}));
        assert_eq!(
            raise_window_args(412, Some(7)),
            json!({"pid": 412, "window_id": 7})
        );
        assert_eq!(
            resize_window_args(412, 7, 1, 2, 800, 600),
            json!({"pid": 412, "window_id": 7, "x": 1, "y": 2, "w": 800, "h": 600})
        );
        let receipt = AppsJobReceipt {
            id: String::from(UUID_A),
            channel: AppsChannel::User,
            op: AppOp::InstallPkg,
            ttl_ms: 600_000,
        };
        assert_eq!(receipt.wait_timeout(), Duration::from_millis(602_000));
    }

    #[test]
    fn submit_maps_enqueue_errors() {
        let service = AppsJobService::new();
        let client = AppsJobClient::new(service);
        assert_eq!(
            client
                .submit_list_apps(true, None, None)
                .map(|receipt| receipt.op),
            Ok(AppOp::ListApps)
        );
        assert!(matches!(
            client.submit_list_apps(true, Some(49), None),
            Err(AppsClientError::InvalidArgs(_))
        ));
        assert!(matches!(
            client.submit(AppsChannel::User, AppOp::InstallPkg, json!({})),
            Err(AppsClientError::Unsupported(_))
        ));
        assert!(matches!(
            client.submit_install_pkg("../Foo.pkg", &"a".repeat(64), false),
            Err(AppsClientError::InvalidArgs(_))
        ));
        assert_eq!(client.service().pending_jobs(AppsChannel::User), 1);
        assert!(client.submit_launch_bundle("com.apple.Safari").is_ok());
        assert!(client.submit_launch_path("/Applications/Foo.app").is_ok());
        assert!(
            client
                .submit_install(
                    &format!(".apps-inbox/{UUID_A}/Foo.dmg"),
                    "dmg",
                    &"a".repeat(64),
                    false
                )
                .is_ok()
        );
    }

    #[tokio::test]
    async fn submit_and_wait_runs_round_trip() {
        let service = AppsJobService::new();
        let client = AppsJobClient::new(service.clone());
        let waiter = tokio::spawn(async move {
            client
                .submit_and_wait(AppsChannel::User, AppOp::ShrinkPreflight, json!({}))
                .await
        });
        let mut job = None;
        for _ in 0..100 {
            if let Some(delivered) = service.poll_ready(AppsChannel::User) {
                job = Some(delivered);
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let job = job.expect("job delivered");
        let body = serde_json::to_vec(&json!({
            "v": 1,
            "id": job.id,
            "ok": true,
            "result": {"free_bytes": 1, "volume": "/System/Volumes/Data", "trim_supported": true, "apfs": true},
        }))
        .expect("json");
        service.submit_result_json(AppsChannel::User, &body);
        let result = waiter.await.expect("join").expect("result");
        assert_eq!(result["free_bytes"], 1);
    }

    #[tokio::test]
    async fn submit_wait_round_trip_and_guest_error_mapping() {
        let service = AppsJobService::new();
        let client = AppsJobClient::new(service.clone());
        let receipt = client.submit_list_apps(false, None, None).expect("submit");
        let job = service.poll_ready(AppsChannel::User).expect("delivered");
        assert_eq!(job.id, receipt.id);
        let wait_client = client.clone();
        let wait_receipt = receipt.clone();
        let waiter = tokio::spawn(async move {
            wait_client
                .wait(&wait_receipt, Duration::from_secs(2))
                .await
        });
        tokio::task::yield_now().await;
        let body = serde_json::to_vec(&json!({
            "v": 1,
            "id": receipt.id,
            "ok": true,
            "result": {"apps": [], "guest_arch": "x86_64", "icons": [], "icons_truncated": false},
        }))
        .expect("json");
        assert_eq!(
            service.submit_result_json(AppsChannel::User, &body),
            reims_guest_bridge::SubmitOutcome::Accepted
        );
        let result = waiter.await.expect("join").expect("result");
        assert_eq!(result["guest_arch"], "x86_64");
        // Guest failure maps to a typed error.
        let receipt = client
            .submit_uninstall("com.example.Missing")
            .expect("submit");
        service.poll_ready(AppsChannel::User).expect("delivered");
        let failure = serde_json::to_vec(&json!({
            "v": 1,
            "id": receipt.id,
            "ok": false,
            "error": {"code": "NotFound", "message": "app not found", "detail": {"bundle": "com.example.Missing"}},
        }))
        .expect("json");
        service.submit_result_json(AppsChannel::User, &failure);
        let error = client
            .wait(&receipt, Duration::from_secs(1))
            .await
            .expect_err("guest failure");
        assert_eq!(
            error,
            AppsClientError::Guest {
                code: AppErrorCode::NotFound,
                message: String::from("app not found"),
                detail: Some(json!({"bundle": "com.example.Missing"})),
            }
        );
        // Unknown receipt id.
        let unknown = AppsJobReceipt {
            id: String::from("00000000-0000-4000-8000-000000000000"),
            channel: AppsChannel::User,
            op: AppOp::Shrink,
            ttl_ms: 5,
        };
        assert_eq!(
            client.wait(&unknown, Duration::from_millis(1)).await,
            Err(AppsClientError::UnknownJob)
        );
        // Expired job maps to Timeout.
        let short = client
            .submit_with_ttl(AppsChannel::User, AppOp::Shrink, json!({}), Some(20))
            .expect("submit short");
        let error = client
            .wait(&short, Duration::from_secs(1))
            .await
            .expect_err("timeout");
        assert_eq!(error, AppsClientError::Timeout);
        // Failure envelope shape is accepted.
        let payload = AppErrorPayload::new(AppErrorCode::Busy, "busy");
        assert_eq!(payload.code, AppErrorCode::Busy);
    }

    #[tokio::test]
    async fn full_queue_maps_to_busy_and_root_channel_submits() {
        let service = AppsJobService::new();
        let client = AppsJobClient::new(service.clone());
        for _ in 0..reims_guest_bridge::MAX_APPS_PENDING_JOBS {
            service
                .enqueue(AppsChannel::User, AppOp::Shrink, json!({}), None)
                .expect("fill queue");
        }
        assert_eq!(
            client.submit_list_apps(false, None, None),
            Err(AppsClientError::Busy)
        );
        let root = client
            .submit_install_pkg(
                &format!(".apps-inbox/{UUID_A}/Foo.pkg"),
                &"b".repeat(64),
                false,
            )
            .expect("root submit");
        assert_eq!(root.channel, AppsChannel::Root);
        assert_eq!(root.op, AppOp::InstallPkg);
        let polled = service.poll_ready(AppsChannel::Root).expect("root job");
        assert_eq!(polled.id, root.id);
        assert_eq!(polled.op, AppOp::InstallPkg);
    }

    #[test]
    fn focus_raise_handler_enqueues_raise_window_on_user_channel() {
        let service = AppsJobService::new();
        let handler = raise_window_handler(service.clone());
        handler(412, 42);
        let polled = service.poll_ready(AppsChannel::User).expect("raise job");
        assert_eq!(polled.op, AppOp::RaiseWindow);
        assert_eq!(polled.args, json!({"pid": 412, "window_id": 42}));
    }
}
