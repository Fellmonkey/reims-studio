#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! Worker loop, protocol dispatch and idempotency tests for app jobs.

mod apps_support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use apps_support::{UUID_A, envelope_json, job_body};
use reims_guest_agent::ShutdownHandle;
use reims_guest_agent::apps::backend::AppsBackend;
use reims_guest_agent::apps::cache::RecentResultCache;
use reims_guest_agent::apps::protocol::{
    GuestError, JobOutcome, UserJob, decode_user_job, encode_result_envelope, parse_job_envelope,
};
use reims_guest_agent::apps::worker::{WorkerConfig, process_job_body, run_worker_until};
use reims_guest_agent::bridge::BridgeClient;
use reims_guest_bridge::{
    AppErrorCode, AppJobOutcome, AppOp, AppsChannel, AppsJobService, BridgeConfig, PollOutcome,
    serve_on,
};
use serde_json::{Value, json};

struct RecordingBackend {
    list_calls: AtomicUsize,
    launch_calls: AtomicUsize,
    shrink_calls: AtomicUsize,
}

impl RecordingBackend {
    fn new() -> Self {
        Self {
            list_calls: AtomicUsize::new(0),
            launch_calls: AtomicUsize::new(0),
            shrink_calls: AtomicUsize::new(0),
        }
    }

    fn total(&self) -> usize {
        self.list_calls.load(Ordering::SeqCst)
            + self.launch_calls.load(Ordering::SeqCst)
            + self.shrink_calls.load(Ordering::SeqCst)
    }
}

impl AppsBackend for RecordingBackend {
    fn execute(&self, job: &UserJob) -> JobOutcome {
        match job {
            UserJob::ListApps(_) => {
                self.list_calls.fetch_add(1, Ordering::SeqCst);
                JobOutcome::Success(json!({
                    "apps": [],
                    "guest_arch": "x86_64",
                    "icons": [],
                    "icons_truncated": false,
                }))
            }
            UserJob::Launch(_) => {
                self.launch_calls.fetch_add(1, Ordering::SeqCst);
                JobOutcome::Success(json!({"pid": 7}))
            }
            UserJob::Shrink => {
                self.shrink_calls.fetch_add(1, Ordering::SeqCst);
                JobOutcome::Failure(
                    GuestError::new(reims_guest_agent::apps::protocol::ErrorCode::Busy, "busy")
                        .with_detail(json!({"op": "shrink"})),
                )
            }
            _ => JobOutcome::Success(json!({"ok": true})),
        }
    }
}

#[test]
fn process_job_body_caches_results_and_maps_errors() {
    let backend = RecordingBackend::new();
    let mut cache = RecentResultCache::new();
    let body = job_body(
        UUID_A,
        "list_apps",
        json!({"with_icons": true, "icon_size": 256, "max_icons": 48}),
    );
    let first = process_job_body(&body, &backend, &mut cache, 1_000, None).expect("result");
    let value = envelope_json(&first);
    assert_eq!(value["v"], 1);
    assert_eq!(value["id"], UUID_A);
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["guest_arch"], "x86_64");
    assert_eq!(backend.total(), 1);
    // Same job id redelivered: cached body is replayed, the backend is not called.
    let second = process_job_body(&body, &backend, &mut cache, 1_100, None).expect("replay");
    assert_eq!(first, second);
    assert_eq!(backend.total(), 1);
    // A different job with an unknown op returns Unsupported without running anything.
    let unknown = job_body(
        "11111111-1111-4111-8111-111111111111",
        "forget_receipt",
        json!({}),
    );
    let reply = process_job_body(&unknown, &backend, &mut cache, 1_200, None).expect("result");
    let value = envelope_json(&reply);
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "Unsupported");
    assert_eq!(value["error"]["detail"]["op"], "forget_receipt");
    assert_eq!(backend.total(), 1);
    // Invalid staged paths are rejected before execution.
    let bad_path = job_body(
        "22222222-2222-4222-8222-222222222222",
        "install",
        json!({
            "path": "../escape.dmg",
            "kind": "dmg",
            "sha256": "a".repeat(64),
            "replace": false,
        }),
    );
    let reply = process_job_body(&bad_path, &backend, &mut cache, 1_300, None).expect("result");
    assert_eq!(envelope_json(&reply)["error"]["code"], "InvalidPath");
    // Unparseable bodies are ignored.
    assert!(process_job_body(b"{}", &backend, &mut cache, 1_400, None).is_none());
    let mut weird = body.clone();
    weird.extend_from_slice(b"garbage");
    assert!(process_job_body(&weird, &backend, &mut cache, 1_400, None).is_none());
    // Cache persistence round-trip.
    let dir = tempfile::tempdir().expect("temp");
    let cache_path = dir.path().join("apps-results.json");
    cache.insert(String::from(UUID_A), first.clone(), 2_000);
    reims_guest_agent::apps::root::save_cache(&cache, &cache_path);
    let loaded = reims_guest_agent::apps::worker::load_result_cache(Some(&cache_path));
    assert!(!loaded.is_empty());
}

#[test]
fn protocol_decode_matches_worker_dispatch() {
    let launch = job_body(UUID_A, "launch", json!({"bundle": "com.apple.Safari"}));
    let inbound = parse_job_envelope(&launch).expect("envelope");
    let job = decode_user_job(&inbound).expect("job");
    assert_eq!(job.op_name(), "launch");
    let failure = encode_result_envelope(
        UUID_A,
        "launch",
        &JobOutcome::Failure(GuestError::not_found_bundle("com.apple.Safari")),
    );
    let value: Value = serde_json::from_str(&failure).expect("json");
    assert_eq!(value["error"]["code"], "NotFound");
    assert_eq!(value["error"]["detail"]["bundle"], "com.apple.Safari");
}

#[tokio::test]
async fn worker_loop_runs_bridge_jobs_and_stops_on_shutdown() {
    let directory = tempfile::tempdir().expect("temp");
    let share = directory.path().join("share");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let service = AppsJobService::new();
    let config = BridgeConfig::new(0, "secret", share).with_apps_jobs(Some(service.clone()));
    let server = tokio::spawn(serve_on(listener, config));
    let backend = Arc::new(RecordingBackend::new());
    let cache = Arc::new(Mutex::new(RecentResultCache::new()));
    let shutdown = ShutdownHandle::default();
    let worker = tokio::spawn(run_worker_until(
        BridgeClient::loopback(address, "secret"),
        WorkerConfig {
            agent: String::from("test-agent"),
            poll_wait_secs: 1,
            result_cache_path: Some(directory.path().join("apps-results.json")),
        },
        backend.clone(),
        cache.clone(),
        shutdown.clone(),
    ));
    let list_id = service
        .enqueue(
            AppsChannel::User,
            AppOp::ListApps,
            json!({"with_icons": false}),
            None,
        )
        .expect("enqueue list");
    let launch_id = service
        .enqueue(
            AppsChannel::User,
            AppOp::Launch,
            json!({"bundle": "com.apple.Safari"}),
            None,
        )
        .expect("enqueue launch");
    let shrink_id = service
        .enqueue(AppsChannel::User, AppOp::Shrink, json!({}), None)
        .expect("enqueue shrink");
    let list_outcome = tokio::time::timeout(
        Duration::from_secs(5),
        service.wait(AppsChannel::User, &list_id, Duration::from_secs(4)),
    )
    .await
    .expect("list wait timed out")
    .expect("list finished");
    assert_eq!(
        list_outcome,
        AppJobOutcome::Success {
            result: json!({
                "apps": [],
                "guest_arch": "x86_64",
                "icons": [],
                "icons_truncated": false,
            })
        }
    );
    let launch_outcome = service
        .wait(AppsChannel::User, &launch_id, Duration::from_secs(4))
        .await
        .expect("launch finished");
    assert_eq!(
        launch_outcome,
        AppJobOutcome::Success {
            result: json!({"pid": 7})
        }
    );
    let shrink_outcome = service
        .wait(AppsChannel::User, &shrink_id, Duration::from_secs(4))
        .await
        .expect("shrink finished");
    match shrink_outcome {
        AppJobOutcome::Failure { error } => {
            assert_eq!(error.code, AppErrorCode::Busy);
            assert_eq!(error.detail.expect("detail")["op"], "shrink");
        }
        other => panic!("unexpected shrink outcome: {other:?}"),
    }
    assert_eq!(backend.total(), 3);
    shutdown.request();
    tokio::time::timeout(Duration::from_secs(3), worker)
        .await
        .expect("worker stops on shutdown")
        .expect("worker join");
    let idle = service
        .poll(AppsChannel::User, Duration::from_millis(20))
        .await;
    assert!(matches!(idle, PollOutcome::None));
    server.abort();
}

#[tokio::test]
async fn worker_exits_immediately_when_shutdown_is_already_requested() {
    let directory = tempfile::tempdir().expect("temp");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let service = AppsJobService::new();
    let config = BridgeConfig::new(0, "secret", directory.path().join("share"))
        .with_apps_jobs(Some(service));
    let server = tokio::spawn(serve_on(listener, config));
    let shutdown = ShutdownHandle::default();
    shutdown.request();
    let worker = tokio::spawn(run_worker_until(
        BridgeClient::loopback(address, "secret"),
        WorkerConfig::default(),
        Arc::new(RecordingBackend::new()),
        Arc::new(Mutex::new(RecentResultCache::new())),
        shutdown,
    ));
    tokio::time::timeout(Duration::from_secs(2), worker)
        .await
        .expect("worker exits at once")
        .expect("join");
    server.abort();
}
