//! App-jobs service, HTTP routes, leases, idempotency and limit tests.

use std::net::SocketAddr;
use std::time::Duration;

use serde_json::{Value, json};

use super::fixture::{http_request, request, request_bytes, response_body};
use crate::{
    APPS_HISTORY_TTL_MS, AppErrorCode, AppErrorPayload, AppJobOutcome, AppOp, AppsChannel,
    AppsJobService, BridgeConfig, BridgeError, EnqueueError, MAX_APPS_HISTORY,
    MAX_APPS_PENDING_JOBS, MAX_APPS_RESULT_BYTES, SubmitOutcome, WaitError, serve_on,
};

const UUID_A: &str = "6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70";
const UUID_B: &str = "0d4b4c7a-9f0e-4c7a-8f0e-2b3c4d5e6f70";

fn valid_inbox_path(ext: &str) -> String {
    format!(".apps-inbox/{UUID_A}/Foo.{ext}")
}

fn list_args(with_icons: bool) -> Value {
    json!({"with_icons": with_icons})
}

fn launch_args() -> Value {
    json!({"bundle": "com.apple.Safari"})
}

fn install_args() -> Value {
    json!({
        "path": valid_inbox_path("dmg"),
        "kind": "dmg",
        "sha256": "a".repeat(64),
        "replace": false,
    })
}

fn install_pkg_args() -> Value {
    json!({
        "path": valid_inbox_path("pkg"),
        "sha256": "b".repeat(64),
        "replace": false,
    })
}

fn success_body(id: &str, result: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"v": 1, "id": id, "ok": true, "result": result}))
        .expect("serialize result")
}

fn failure_body(id: &str, code: &str, message: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "v": 1,
        "id": id,
        "ok": false,
        "error": {"code": code, "message": message},
    }))
    .expect("serialize failure")
}

struct AppsFixture {
    _directory: tempfile::TempDir,
    address: SocketAddr,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
    service: AppsJobService,
}

impl Drop for AppsFixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn apps_fixture() -> AppsFixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let service = AppsJobService::new();
    let config = BridgeConfig::new(0, "secret", share).with_apps_jobs(Some(service.clone()));
    let server = tokio::spawn(serve_on(listener, config));
    AppsFixture {
        _directory: directory,
        address,
        server,
        service,
    }
}

fn status_of(response: &[u8]) -> String {
    String::from_utf8_lossy(response)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn apps_routes_answer_503_without_service_and_401_without_bearer() {
    let fixture = super::fixture::fixture().await;
    let requests = [
        ("GET", "/apps/poll?agent=a"),
        ("POST", "/apps/result"),
        ("GET", "/apps/root/poll?agent=a"),
        ("POST", "/apps/root/result"),
    ];
    for (method, path) in requests {
        let response = request(fixture.address, &http_request(method, path, b"{}")).await;
        assert!(
            response.contains("503 Service Unavailable"),
            "{method} {path}: {response}"
        );
        assert!(response.contains("apps jobs disabled"), "{response}");
        let raw =
            format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{{}}");
        let response = request(fixture.address, raw.as_bytes()).await;
        assert!(response.contains("401 Unauthorized"), "{response}");
    }
}

#[test]
fn poll_query_parses_agent_and_clamps_wait() {
    let parse = crate::apps_jobs::parse_poll_query;
    assert_eq!(parse(None), Err("missing agent"));
    assert_eq!(parse(Some("wait=5")), Err("missing agent"));
    assert_eq!(parse(Some("agent=")), Err("bad agent"));
    assert_eq!(parse(Some("agent=a b")), Err("bad agent"));
    assert_eq!(
        parse(Some(&format!("agent={}", "a".repeat(33)))),
        Err("bad agent")
    );
    let (agent, wait) = parse(Some("agent=agent_1-A&wait=7")).expect("valid");
    assert_eq!(agent, "agent_1-A");
    assert_eq!(wait, Duration::from_secs(7));
    assert_eq!(
        parse(Some("agent=a")).expect("default").1,
        Duration::from_secs(25)
    );
    assert_eq!(
        parse(Some("agent=a&wait=0")).expect("clamp low").1,
        Duration::from_secs(1)
    );
    assert_eq!(
        parse(Some("agent=a&wait=999")).expect("clamp high").1,
        Duration::from_secs(30)
    );
    assert_eq!(
        parse(Some("agent=a&wait=abc"))
            .expect("non-numeric default")
            .1,
        Duration::from_secs(25)
    );
    assert_eq!(
        parse(Some("agent=a&channel=root&wait=3"))
            .expect("channel ignored")
            .1,
        Duration::from_secs(3)
    );
}

#[tokio::test]
async fn poll_delivers_fifo_redelivers_and_wakes_on_result() {
    let service = AppsJobService::new();
    let first = service
        .enqueue(AppsChannel::User, AppOp::ListApps, list_args(false), None)
        .expect("enqueue first");
    let second = service
        .enqueue(AppsChannel::User, AppOp::Launch, launch_args(), None)
        .expect("enqueue second");
    let first_job = service.poll_ready(AppsChannel::User).expect("first job");
    assert_eq!(first_job.v, 1);
    assert_eq!(first_job.id, first);
    assert_eq!(first_job.op, AppOp::ListApps);
    assert_eq!(first_job.args, list_args(false));
    assert_eq!(first_job.ttl_ms, 15_000);
    assert_eq!(first_job.lease_ms, 15_000);
    assert!(first_job.created_ms > 0);
    assert!(service.poll_ready(AppsChannel::User).is_none());
    assert_eq!(service.pending_jobs(AppsChannel::User), 2);
    // A result wakes the waiter and frees the head for the next job.
    let waiter = {
        let service = service.clone();
        let first_id = first.clone();
        tokio::spawn(async move {
            service
                .wait(AppsChannel::User, &first_id, Duration::from_secs(5))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    let body = success_body(&first, json!({"apps": [], "icons": []}));
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &body),
        SubmitOutcome::Accepted
    );
    let outcome = waiter.await.expect("join").expect("wait result");
    assert_eq!(
        outcome,
        AppJobOutcome::Success {
            result: json!({"apps": [], "icons": []})
        }
    );
    let second_job = service.poll_ready(AppsChannel::User).expect("second job");
    assert_eq!(second_job.id, second);
    assert_eq!(second_job.op, AppOp::Launch);
}

#[tokio::test]
async fn short_ttl_expires_redelivers_and_reports_timeout() {
    let service = AppsJobService::new();
    let id = service
        .enqueue_at(
            AppsChannel::User,
            AppOp::Shrink,
            json!({}),
            Some(120),
            1_000,
        )
        .expect("enqueue");
    let job = service
        .poll_ready_at(AppsChannel::User, 1_000)
        .expect("delivered");
    assert_eq!(job.lease_ms, 120);
    assert!(service.poll_ready_at(AppsChannel::User, 1_050).is_none());
    let again = service.poll_ready_at(AppsChannel::User, 1_121);
    assert!(again.is_none(), "job expired at 1120, expected nothing");
    assert_eq!(
        service.submit_result_json_at(AppsChannel::User, &success_body(&id, json!({})), 1_121),
        SubmitOutcome::UnknownJob
    );
    assert_eq!(service.pending_jobs(AppsChannel::User), 0);
    // Waiter sees Timeout once the job TTL expires.
    let id2 = service
        .enqueue(AppsChannel::User, AppOp::Shrink, json!({}), Some(40))
        .expect("enqueue short");
    let error = service
        .wait(AppsChannel::User, &id2, Duration::from_secs(2))
        .await
        .expect_err("expired job must time out");
    assert_eq!(error, WaitError::Timeout);
    assert_eq!(
        service
            .wait(
                AppsChannel::User,
                "00000000-0000-4000-8000-000000000000",
                Duration::from_millis(1)
            )
            .await,
        Err(WaitError::UnknownJob)
    );
}

#[tokio::test]
async fn short_lease_redelivers_same_job_id() {
    let service = AppsJobService::new();
    let id = service
        .enqueue_at(
            AppsChannel::User,
            AppOp::ShrinkPreflight,
            json!({}),
            Some(60_000),
            0,
        )
        .expect("enqueue");
    let first = service
        .poll_ready_at(AppsChannel::User, 0)
        .expect("first delivery");
    assert_eq!(first.id, id);
    assert_eq!(first.lease_ms, 30_000);
    assert!(service.poll_ready_at(AppsChannel::User, 29_999).is_none());
    let redelivered = service
        .poll_ready_at(AppsChannel::User, 30_000)
        .expect("lease expired");
    assert_eq!(redelivered.id, id);
    assert_eq!(redelivered.created_ms, 0);
    assert!(service.poll_ready_at(AppsChannel::User, 30_001).is_none());
}

#[tokio::test]
async fn poll_wait_returns_none_and_wakes_on_enqueue() {
    let service = AppsJobService::new();
    let started = tokio::time::Instant::now();
    assert!(
        service
            .poll(AppsChannel::User, Duration::from_millis(60))
            .await
            .job()
            .is_none()
    );
    assert!(started.elapsed() >= Duration::from_millis(50));
    let poller = {
        let service = service.clone();
        tokio::spawn(async move {
            service
                .poll(AppsChannel::Root, Duration::from_secs(5))
                .await
                .job()
        })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    let id = service
        .enqueue(
            AppsChannel::Root,
            AppOp::InstallPkg,
            install_pkg_args(),
            None,
        )
        .expect("enqueue root");
    let job = tokio::time::timeout(Duration::from_secs(2), poller)
        .await
        .expect("poller woke")
        .expect("join")
        .expect("job");
    assert_eq!(job.id, id);
    assert_eq!(job.op, AppOp::InstallPkg);
}

#[tokio::test]
async fn result_idempotency_conflict_and_unknown_job() {
    let service = AppsJobService::new();
    let id = service
        .enqueue(
            AppsChannel::Root,
            AppOp::InstallPkg,
            install_pkg_args(),
            None,
        )
        .expect("enqueue root");
    assert!(service.poll_ready(AppsChannel::Root).is_some());
    let body_ok = success_body(
        &id,
        json!({"bundle": "com.example.Foo", "elevation": "root_helper"}),
    );
    let missing_elevation = success_body(&id, json!({"bundle": "com.example.Foo"}));
    assert_eq!(
        service.submit_result_json(AppsChannel::Root, &missing_elevation),
        SubmitOutcome::Invalid("result violates operation limits")
    );
    assert_eq!(service.pending_jobs(AppsChannel::Root), 1);
    assert_eq!(
        service.submit_result_json(AppsChannel::Root, &body_ok),
        SubmitOutcome::Accepted
    );
    // Identical semantics with different whitespace is a duplicate.
    let reordered = serde_json::to_vec(&json!({
        "id": id,
        "ok": true,
        "result": {"elevation": "root_helper", "bundle": "com.example.Foo"},
        "v": 1,
    }))
    .expect("serialize");
    assert_eq!(
        service.submit_result_json(AppsChannel::Root, &reordered),
        SubmitOutcome::Duplicate
    );
    let different = success_body(
        &id,
        json!({"bundle": "com.example.Bar", "elevation": "root_helper"}),
    );
    assert_eq!(
        service.submit_result_json(AppsChannel::Root, &different),
        SubmitOutcome::AlreadyFinished
    );
    // A job id from the root channel is unknown on the user channel.
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &body_ok),
        SubmitOutcome::UnknownJob
    );
    let unknown = success_body(UUID_B, json!({}));
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &unknown),
        SubmitOutcome::UnknownJob
    );
    // Failure envelopes validate message and code.
    let id2 = service
        .enqueue(AppsChannel::User, AppOp::ListApps, list_args(false), None)
        .expect("enqueue user");
    assert!(service.poll_ready(AppsChannel::User).is_some());
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &failure_body(&id2, "Bogus", "nope")),
        SubmitOutcome::Invalid("bad json")
    );
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &failure_body(&id2, "NotFound", "")),
        SubmitOutcome::Invalid("invalid error payload")
    );
    let long_message = "x".repeat(crate::MAX_APPS_ERROR_MESSAGE_BYTES + 1);
    assert_eq!(
        service.submit_result_json(
            AppsChannel::User,
            &failure_body(&id2, "NotFound", &long_message)
        ),
        SubmitOutcome::Invalid("invalid error payload")
    );
    let failure = failure_body(&id2, "NotFound", "app not found");
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &failure),
        SubmitOutcome::Accepted
    );
    let waiter = service
        .wait(AppsChannel::User, &id2, Duration::from_millis(10))
        .await
        .expect("finished");
    assert_eq!(
        waiter,
        AppJobOutcome::Failure {
            error: AppErrorPayload::new(AppErrorCode::NotFound, "app not found")
        }
    );
    // Missing result, both result and error, wrong version and bad id.
    for bad in [
        br#"{"v":1,"id":"00000000-0000-4000-8000-000000000000","ok":true}"#.as_slice(),
        br#"{"v":2,"id":"00000000-0000-4000-8000-000000000000","ok":true,"result":{}}"#.as_slice(),
        br#"{"v":1,"id":"bad","ok":true,"result":{}}"#.as_slice(),
        br#"{"v":1,"id":"00000000-0000-4000-8000-000000000000","ok":true,"result":{},"error":{"code":"Failed","message":"x"}}"#.as_slice(),
        br#"{"v":1,"id":"00000000-0000-4000-8000-000000000000","ok":true,"result":{},"extra":1}"#.as_slice(),
    ] {
        assert!(
            matches!(
                service.submit_result_json(AppsChannel::User, bad),
                SubmitOutcome::Invalid(_)
            ),
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[tokio::test]
async fn enqueue_allowlists_and_argument_validation() {
    let service = AppsJobService::new();
    assert_eq!(
        service.enqueue(
            AppsChannel::User,
            AppOp::InstallPkg,
            install_pkg_args(),
            None
        ),
        Err(EnqueueError::UnsupportedOp(String::from("install_pkg")))
    );
    for op in [
        AppOp::ListApps,
        AppOp::Install,
        AppOp::Uninstall,
        AppOp::Shrink,
    ] {
        assert!(matches!(
            service.enqueue(AppsChannel::Root, op, json!({}), None),
            Err(EnqueueError::UnsupportedOp(_))
        ));
    }
    // Valid user jobs across the allowlist.
    for (op, args) in [
        (
            AppOp::ListApps,
            json!({"with_icons": true, "icon_size": 256, "max_icons": 48}),
        ),
        (
            AppOp::ListApps,
            json!({"with_icons": true, "bundles": ["com.apple.Safari"]}),
        ),
        (AppOp::Launch, launch_args()),
        (AppOp::Launch, json!({"path": "/Applications/Foo.app"})),
        (AppOp::Install, install_args()),
        (AppOp::Uninstall, json!({"bundle": "com.example.Foo"})),
        (AppOp::RaiseWindow, json!({"pid": 412})),
        (AppOp::RaiseWindow, json!({"pid": 412, "window_id": 1042})),
        (
            AppOp::ResizeWindow,
            json!({"pid": 412, "window_id": 1042, "x": 0, "y": 0, "w": 800, "h": 600}),
        ),
        (AppOp::ShrinkPreflight, json!({})),
        (AppOp::Shrink, json!({})),
    ] {
        assert!(
            service
                .enqueue(AppsChannel::User, op, args.clone(), None)
                .is_ok(),
            "{op:?} {args}"
        );
    }
    let invalid = [
        (
            AppOp::ListApps,
            json!({"with_icons": true, "icon_size": 512}),
        ),
        (
            AppOp::ListApps,
            json!({"with_icons": true, "max_icons": 49}),
        ),
        (
            AppOp::ListApps,
            json!({"with_icons": true, "bundles": vec!["a"; 65]}),
        ),
        (AppOp::ListApps, json!({"with_icons": true, "bogus": 1})),
        (AppOp::Launch, json!({})),
        (
            AppOp::Launch,
            json!({"bundle": "a", "path": "/Applications/A.app"}),
        ),
        (AppOp::Launch, json!({"path": "relative.app"})),
        (AppOp::Launch, json!({"bundle": ""})),
        (
            AppOp::Install,
            json!({"path": "../escape.dmg", "kind": "dmg", "sha256": "a".repeat(64), "replace": false}),
        ),
        (
            AppOp::Install,
            json!({"path": format!(".apps-inbox/{UUID_A}/Foo.app"), "kind": "dmg", "sha256": "a".repeat(64), "replace": false}),
        ),
        (
            AppOp::Install,
            json!({"path": valid_inbox_path("dmg"), "kind": "pkg", "sha256": "a".repeat(64), "replace": false}),
        ),
        (
            AppOp::Install,
            json!({"path": valid_inbox_path("dmg"), "kind": "dmg", "sha256": "A".repeat(64), "replace": false}),
        ),
        (
            AppOp::Install,
            json!({"path": valid_inbox_path("dmg"), "kind": "dmg", "sha256": "abc", "replace": false}),
        ),
        (
            AppOp::Install,
            json!({"path": format!(".apps-inbox/{}/Foo.dmg", UUID_A.to_uppercase()), "kind": "dmg", "sha256": "a".repeat(64), "replace": false}),
        ),
        (AppOp::Uninstall, json!({"bundle": ""})),
        (AppOp::RaiseWindow, json!({"pid": 0})),
        (AppOp::RaiseWindow, json!({"pid": 10, "window_id": 0})),
        (
            AppOp::ResizeWindow,
            json!({"pid": 10, "window_id": 2, "x": 0, "y": 0, "w": 63, "h": 600}),
        ),
        (
            AppOp::ResizeWindow,
            json!({"pid": 10, "window_id": 2, "x": 0, "y": 0, "w": 800, "h": 8193}),
        ),
        (AppOp::Shrink, json!({"force": true})),
    ];
    for (op, args) in invalid {
        assert!(
            matches!(
                service.enqueue(AppsChannel::User, op, args, None),
                Err(EnqueueError::InvalidArgs(_))
            ),
            "{op:?} must reject"
        );
    }
    // Root accepts only install_pkg with a .pkg staged path.
    assert!(
        service
            .enqueue(
                AppsChannel::Root,
                AppOp::InstallPkg,
                install_pkg_args(),
                None
            )
            .is_ok()
    );
    let wrong_path =
        json!({"path": valid_inbox_path("dmg"), "sha256": "b".repeat(64), "replace": false});
    assert!(matches!(
        service.enqueue(AppsChannel::Root, AppOp::InstallPkg, wrong_path, None),
        Err(EnqueueError::InvalidArgs(_))
    ));
    assert!(matches!(
        service.enqueue(AppsChannel::User, AppOp::Shrink, json!({}), Some(0)),
        Err(EnqueueError::InvalidArgs(_))
    ));
}

#[tokio::test]
async fn pending_cap_history_cap_and_reset() {
    let service = AppsJobService::new();
    let mut ids = std::collections::VecDeque::new();
    for _ in 0..MAX_APPS_PENDING_JOBS {
        ids.push_back(
            service
                .enqueue_at(
                    AppsChannel::User,
                    AppOp::ShrinkPreflight,
                    json!({}),
                    None,
                    0,
                )
                .expect("enqueue"),
        );
    }
    assert!(matches!(
        service.enqueue_at(
            AppsChannel::User,
            AppOp::ShrinkPreflight,
            json!({}),
            None,
            0
        ),
        Err(EnqueueError::Busy)
    ));
    // Completing one frees a slot; history stays bounded at 64.
    for index in 0..(MAX_APPS_HISTORY + 6) {
        let id = if let Some(id) = ids.pop_front() {
            id
        } else {
            service
                .enqueue_at(
                    AppsChannel::User,
                    AppOp::ShrinkPreflight,
                    json!({}),
                    None,
                    1_000,
                )
                .expect("enqueue more")
        };
        let job = service
            .poll_ready_at(AppsChannel::User, 1_000)
            .expect("deliver");
        assert_eq!(job.id, id);
        assert_eq!(
            service.submit_result_json_at(
                AppsChannel::User,
                &success_body(&id, json!({"ok": index})),
                1_000
            ),
            SubmitOutcome::Accepted
        );
    }
    assert_eq!(service.history_len(AppsChannel::User), MAX_APPS_HISTORY);
    // History entries older than 10 minutes are purged.
    assert_eq!(service.history_len(AppsChannel::User), MAX_APPS_HISTORY);
    let id = service
        .enqueue_at(
            AppsChannel::User,
            AppOp::ShrinkPreflight,
            json!({}),
            None,
            1_000_000,
        )
        .expect("late job");
    let _ = service.poll_ready_at(AppsChannel::User, 1_000_000);
    assert_eq!(
        service.submit_result_json_at(
            AppsChannel::User,
            &success_body(&id, json!({"ok": true})),
            1_000_000
        ),
        SubmitOutcome::Accepted
    );
    assert_eq!(service.history_len(AppsChannel::User), 1);
    assert_eq!(MAX_APPS_HISTORY, 64);
    assert_eq!(APPS_HISTORY_TTL_MS, 600_000);
    // Reset drops everything.
    let pending = service
        .enqueue(AppsChannel::User, AppOp::ShrinkPreflight, json!({}), None)
        .expect("pending");
    service.reset();
    assert_eq!(service.pending_jobs(AppsChannel::User), 0);
    assert_eq!(service.history_len(AppsChannel::User), 0);
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &success_body(&pending, json!({}))),
        SubmitOutcome::UnknownJob
    );
}

#[tokio::test]
async fn result_body_and_result_size_limits() {
    let service = AppsJobService::new();
    let id = service
        .enqueue(AppsChannel::User, AppOp::Shrink, json!({}), None)
        .expect("enqueue");
    let _ = service.poll_ready(AppsChannel::User);
    let big_result = json!({"blob": "x".repeat(70 * 1024)});
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &success_body(&id, big_result)),
        SubmitOutcome::Invalid("result violates operation limits")
    );
    // list_apps may carry up to 4 MiB of result.
    let list_id = service
        .enqueue(AppsChannel::User, AppOp::ListApps, list_args(false), None)
        .expect("enqueue list");
    let _ = service.poll_ready(AppsChannel::User);
    let large_list = json!({"apps": [], "blob": "x".repeat(70 * 1024)});
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &success_body(&list_id, large_list)),
        SubmitOutcome::Accepted
    );
    let oversize = vec![b' '; MAX_APPS_RESULT_BYTES + 1];
    assert_eq!(
        service.submit_result_json(AppsChannel::User, &oversize),
        SubmitOutcome::TooLarge
    );
    let detail = json!({"blob": "x".repeat(crate::MAX_APPS_ERROR_DETAIL_BYTES + 10)});
    let error = json!({
        "v": 1,
        "id": id,
        "ok": false,
        "error": {"code": "Failed", "message": "boom", "detail": detail},
    });
    assert_eq!(
        service.submit_result_json(
            AppsChannel::User,
            &serde_json::to_vec(&error).expect("json")
        ),
        SubmitOutcome::Invalid("invalid error payload")
    );
}

#[tokio::test]
async fn http_routes_deliver_jobs_and_map_result_statuses() {
    let fixture = apps_fixture().await;
    // Poll validation and empty long-poll.
    let missing = request(fixture.address, &http_request("GET", "/apps/poll", b"")).await;
    assert!(missing.contains("400 Bad Request"), "{missing}");
    let response = request(
        fixture.address,
        &http_request("GET", "/apps/poll?agent=test&wait=1", b""),
    )
    .await;
    assert!(response.contains("204 No Content"), "{response}");
    // Enqueue a user job and fetch it over HTTP.
    let id = fixture
        .service
        .enqueue(AppsChannel::User, AppOp::Launch, launch_args(), None)
        .expect("enqueue");
    let raw = request_bytes(
        fixture.address,
        &http_request("GET", "/apps/poll?agent=test&wait=1", b""),
    )
    .await;
    assert!(status_of(&raw).contains("200 OK"));
    let job: Value = serde_json::from_slice(response_body(&raw)).expect("job json");
    assert_eq!(job["v"], 1);
    assert_eq!(job["id"], id.as_str());
    assert_eq!(job["op"], "launch");
    assert_eq!(job["args"], launch_args());
    // Second poll while the lease is alive waits and returns 204.
    let response = request(
        fixture.address,
        &http_request("GET", "/apps/poll?agent=test&wait=1", b""),
    )
    .await;
    assert!(response.contains("204 No Content"), "{response}");
    // Result statuses over HTTP.
    let body = success_body(&id, json!({"pid": 412}));
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/result", &body),
    )
    .await;
    assert!(status_of(&raw).contains("204 No Content"));
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/result", &body),
    )
    .await;
    assert!(status_of(&raw).contains("204 No Content"));
    let changed = success_body(&id, json!({"pid": 413}));
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/result", &changed),
    )
    .await;
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("409 Conflict"), "{text}");
    assert!(text.contains("already_finished"), "{text}");
    let unknown = success_body(UUID_B, json!({}));
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/result", &unknown),
    )
    .await;
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("410 Gone"), "{text}");
    assert!(text.contains("unknown_job"), "{text}");
    let raw = request_bytes(fixture.address, &http_request("POST", "/apps/result", b"{")).await;
    assert!(status_of(&raw).contains("400 Bad Request"));
    let too_large = vec![b' '; MAX_APPS_RESULT_BYTES + 1];
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/root/result", &too_large),
    )
    .await;
    assert!(status_of(&raw).contains("413 Payload Too Large"));
    // Root channel job and result.
    let root_id = fixture
        .service
        .enqueue(
            AppsChannel::Root,
            AppOp::InstallPkg,
            install_pkg_args(),
            None,
        )
        .expect("enqueue root");
    let raw = request_bytes(
        fixture.address,
        &http_request("GET", "/apps/root/poll?agent=root-helper&wait=1", b""),
    )
    .await;
    let job: Value = serde_json::from_slice(response_body(&raw)).expect("root job");
    assert_eq!(job["id"], root_id.as_str());
    assert_eq!(job["op"], "install_pkg");
    let missing_elevation = success_body(&root_id, json!({"bundle": "com.example.Foo"}));
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/root/result", &missing_elevation),
    )
    .await;
    assert!(status_of(&raw).contains("400 Bad Request"));
    let root_result = success_body(
        &root_id,
        json!({"bundle": "com.example.Foo", "elevation": "root_helper"}),
    );
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/root/result", &root_result),
    )
    .await;
    assert!(status_of(&raw).contains("204 No Content"));
    let raw = request_bytes(
        fixture.address,
        &http_request("POST", "/apps/result", &root_result),
    )
    .await;
    assert!(status_of(&raw).contains("410 Gone"));
}

#[tokio::test]
async fn http_long_poll_waits_for_enqueued_job() {
    let fixture = apps_fixture().await;
    let address = fixture.address;
    let poller = tokio::spawn(async move {
        request_bytes(
            address,
            &http_request("GET", "/apps/poll?agent=long&wait=4", b""),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    let id = fixture
        .service
        .enqueue(AppsChannel::User, AppOp::Shrink, json!({}), None)
        .expect("enqueue");
    let raw = tokio::time::timeout(Duration::from_secs(3), poller)
        .await
        .expect("long poll finished")
        .expect("join");
    assert!(status_of(&raw).contains("200 OK"));
    let job: Value = serde_json::from_slice(response_body(&raw)).expect("job");
    assert_eq!(job["id"], id.as_str());
}
