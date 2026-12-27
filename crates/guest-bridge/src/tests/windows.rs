//! `/windows` v2 route, merge, staleness and feed tests.

use std::net::SocketAddr;

use proptest::prelude::*;
use serde_json::Value;

use super::fixture::{fixture, http_request, request, request_bytes, response_body};
use crate::{BridgeConfig, BridgeError, MAX_WINDOWS_BYTES, WindowsApply, WindowsFeed, serve_on};

const FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../stream/tests/fixtures/wingeom.ndjson"
));

fn fixture_lines() -> Vec<&'static str> {
    FIXTURE
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect()
}

fn line_with(line: &str, update: impl FnOnce(&mut serde_json::Map<String, Value>)) -> String {
    let mut value: Value = serde_json::from_str(line).expect("fixture line is JSON");
    update(value.as_object_mut().expect("fixture line is an object"));
    serde_json::to_string(&value).expect("serialize message")
}

fn with_seq(line: &str, seq: u64) -> String {
    line_with(line, |object| {
        object.insert(String::from("seq"), Value::from(seq));
    })
}

fn with_inst(line: &str, inst: &str) -> String {
    line_with(line, |object| {
        object.insert(String::from("inst"), Value::from(inst));
    })
}

struct FeedFixture {
    _directory: tempfile::TempDir,
    address: SocketAddr,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
    feed: WindowsFeed,
}

impl Drop for FeedFixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn feed_fixture() -> FeedFixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let feed = WindowsFeed::new();
    let config = BridgeConfig::new(0, "secret", share).with_windows_feed(Some(feed.clone()));
    let server = tokio::spawn(serve_on(listener, config));
    FeedFixture {
        _directory: directory,
        address,
        server,
        feed,
    }
}

async fn post(address: SocketAddr, body: &[u8]) -> String {
    request(address, &http_request("POST", "/windows", body)).await
}

async fn get(address: SocketAddr) -> String {
    request(address, &http_request("GET", "/windows", b"")).await
}

async fn get_json(address: SocketAddr) -> Value {
    let raw = request_bytes(address, &http_request("GET", "/windows", b"")).await;
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("200 OK"), "got: {text}");
    serde_json::from_slice(response_body(&raw)).expect("GET /windows JSON")
}

#[tokio::test]
async fn windows_routes_answer_503_without_a_configured_feed() {
    let fixture = fixture().await;
    for response in [
        request(fixture.address, &http_request("GET", "/windows", b"")).await,
        request(fixture.address, &http_request("POST", "/windows", b"{}")).await,
    ] {
        assert!(
            response.contains("503 Service Unavailable"),
            "got: {response}"
        );
    }
}

#[tokio::test]
async fn windows_requires_the_bridge_bearer_token() {
    let fixture = feed_fixture().await;
    for raw in [
        b"GET /windows HTTP/1.1\r\nHost: localhost\r\n\r\n".as_slice(),
        b"POST /windows HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}".as_slice(),
        b"GET /windows HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\r\n"
            .as_slice(),
    ] {
        let response = request(fixture.address, raw).await;
        assert!(response.contains("401 Unauthorized"), "got: {response}");
    }
    let response = get(fixture.address).await;
    assert!(response.contains("404 Not Found"), "got: {response}");
    assert!(response.ends_with("not reported"), "got: {response}");
    assert!(fixture.feed.view().snapshot.is_none());
}

#[tokio::test]
async fn windows_snapshot_round_trips_through_http() {
    let fixture = feed_fixture().await;
    let lines = fixture_lines();
    let response = post(fixture.address, lines[1].as_bytes()).await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let value = get_json(fixture.address).await;
    assert_eq!(value["v"], 2);
    assert_eq!(value["inst"], "3fa9c2d1");
    assert_eq!(value["seq"], 1);
    assert_eq!(value["t"], 1_767_225_600_012_u64);
    assert_eq!(value["disp"], serde_json::json!([1512, 982]));
    assert_eq!(value["scale"], 2.0);
    assert_eq!(value["front_pid"], 412);
    assert_eq!(value["sr"], false);
    assert_eq!(
        value["menubar"],
        serde_json::json!({"h": 37, "x0": 0, "x1": 1512})
    );
    assert_eq!(value["stale"], false);
    assert_eq!(value["revision"], 1);
    let age = value["age_ms"].as_u64().expect("age_ms is a number");
    assert!(age < 30_000, "age_ms must be host-clock small: {age}");
    let windows = value["windows"].as_array().expect("windows array");
    assert_eq!(windows.len(), 7);
    for (index, window) in windows.iter().enumerate() {
        assert_eq!(window["z"], index as u64);
        assert!(window.get("title").is_none(), "sr=false omits titles");
    }
    assert_eq!(windows[0]["id"], 1042);
    assert_eq!(windows[6]["id"], 1052);
    assert_eq!(windows[6]["on_screen"], false);
    assert_eq!(windows[6]["minimized"], true);
    let raw_404 = request(
        fixture.address,
        b"GET /windows HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(raw_404.contains("200 OK"), "after a snap: {raw_404}");
}

#[tokio::test]
async fn windows_replays_the_fixture_end_to_end() {
    let fixture = feed_fixture().await;
    let lines = fixture_lines();
    for (index, line) in lines.iter().enumerate() {
        let response = post(fixture.address, line.as_bytes()).await;
        assert!(
            response.contains("204 No Content"),
            "line {} rejected: {response}",
            index + 1
        );
    }
    let value = get_json(fixture.address).await;
    assert_eq!(value["v"], 2);
    assert_eq!(value["seq"], 15);
    assert_eq!(value["t"], 1_767_225_630_000_u64);
    assert_eq!(value["front_pid"], 412);
    assert_eq!(value["sr"], true);
    assert_eq!(value["revision"], 15);
    assert_eq!(value["stale"], false);
    let windows = value["windows"].as_array().expect("windows array");
    let ids: Vec<u64> = windows
        .iter()
        .map(|window| window["id"].as_u64().expect("id"))
        .collect();
    assert_eq!(ids, vec![1042, 1043, 1044, 1045, 1050, 1051, 1052]);
    for (index, window) in windows.iter().enumerate() {
        assert_eq!(window["z"], index as u64);
    }
    assert_eq!(windows[0]["title"], "Apple");
    assert_eq!(windows[1]["title"], "Shopping — Notes");
    assert!(windows[2].get("title").is_none());
    assert_eq!(windows[2]["on_screen"], true);
    assert_eq!(windows[2]["minimized"], false);
    assert_eq!(windows[3]["title"], "Style");
    let view = fixture.feed.view();
    assert_eq!(view.revision, 15);
    assert_eq!(
        view.snapshot.as_ref().map(|snapshot| snapshot.seq),
        Some(15)
    );
    assert_eq!(
        view.last_event,
        Some(reims_stream::types::WindowEvent::Space {
            space_id: 123_456_789
        })
    );
    assert_eq!(view.last_event_revision, 12);
}

#[test]
fn windows_seq_gap_duplicates_and_instance_reset() {
    let lines = fixture_lines();
    let feed = WindowsFeed::new();
    assert_eq!(
        feed.apply_json(lines[1].as_bytes(), 1_000),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 1);

    let gap = with_seq(lines[2], 3);
    assert_eq!(
        feed.apply_json(gap.as_bytes(), 1_100),
        WindowsApply::SeqGap,
        "delta seq must be last_seq + 1"
    );
    assert_eq!(feed.view().revision, 1);
    assert_eq!(
        feed.latest().map(|snapshot| snapshot.seq),
        Some(1),
        "a rejected gap leaves the snapshot untouched"
    );

    assert_eq!(
        feed.apply_json(lines[1].as_bytes(), 1_200),
        WindowsApply::Accepted,
        "duplicate snap is idempotent"
    );
    assert_eq!(feed.view().revision, 1);

    assert_eq!(
        feed.apply_json(lines[2].as_bytes(), 2_000),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 2);
    assert_eq!(
        feed.apply_json(lines[2].as_bytes(), 2_100),
        WindowsApply::Accepted,
        "duplicate delta is idempotent"
    );
    assert_eq!(feed.view().revision, 2);

    let new_inst_hb = with_inst(lines[3], "deadbeef");
    assert_eq!(
        feed.apply_json(new_inst_hb.as_bytes(), 2_200),
        WindowsApply::NeedSnap
    );
    let new_inst_delta = with_inst(lines[2], "deadbeef");
    assert_eq!(
        feed.apply_json(new_inst_delta.as_bytes(), 2_300),
        WindowsApply::NeedSnap
    );
    assert_eq!(
        feed.latest().map(|snapshot| snapshot.inst.clone()),
        Some(String::from("3fa9c2d1"))
    );
    let new_snap = with_inst(lines[1], "deadbeef");
    assert_eq!(
        feed.apply_json(new_snap.as_bytes(), 2_400),
        WindowsApply::Accepted,
        "snap from a new instance is accepted as the new base even with an older seq"
    );
    assert_eq!(feed.view().revision, 3);
    assert_eq!(
        feed.latest().map(|snapshot| snapshot.inst.clone()),
        Some(String::from("deadbeef"))
    );
    assert_eq!(
        feed.apply_json(new_inst_delta.as_bytes(), 2_500),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 4);

    // A hello from another instance resets the expected sequence without
    // replacing the displayed snapshot; non-snapshot messages need a snap.
    let hello_b = with_seq(&with_inst(lines[0], "bbbbbbbb"), 0);
    assert_eq!(
        feed.apply_json(hello_b.as_bytes(), 3_000),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 4);
    assert_eq!(
        feed.latest().map(|snapshot| snapshot.inst.clone()),
        Some(String::from("deadbeef"))
    );
    let hb_b = with_seq(&with_inst(lines[3], "bbbbbbbb"), 1);
    assert_eq!(
        feed.apply_json(hb_b.as_bytes(), 3_100),
        WindowsApply::NeedSnap
    );
    let snap_b = with_seq(&with_inst(lines[1], "bbbbbbbb"), 1);
    assert_eq!(
        feed.apply_json(snap_b.as_bytes(), 3_200),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 5);
    assert_eq!(
        feed.latest().map(|snapshot| snapshot.inst.clone()),
        Some(String::from("bbbbbbbb"))
    );

    // First message before any snap: hello is accepted, hb needs a snap.
    let fresh = WindowsFeed::new();
    assert_eq!(
        fresh.apply_json(lines[0].as_bytes(), 4_000),
        WindowsApply::Accepted
    );
    assert_eq!(fresh.view().revision, 0);
    assert_eq!(fresh.http_snapshot(4_000), None);
    assert_eq!(
        fresh.apply_json(lines[3].as_bytes(), 4_100),
        WindowsApply::NeedSnap
    );
    assert_eq!(
        fresh.apply_json(lines[1].as_bytes(), 4_200),
        WindowsApply::Accepted
    );
    assert_eq!(fresh.view().revision, 1);
}

#[test]
fn windows_delta_validation_and_merge_order() {
    let lines = fixture_lines();
    let feed = WindowsFeed::new();
    assert_eq!(
        feed.apply_json(lines[1].as_bytes(), 1_000),
        WindowsApply::Accepted
    );

    let new_without_order = line_with(lines[2], |object| {
        object.remove("order");
        let put = object
            .get_mut("put")
            .and_then(Value::as_array_mut)
            .expect("put array");
        let mut added = put[0].clone();
        added["id"] = Value::from(99_999);
        put.push(added);
    });
    assert_eq!(
        feed.apply_json(new_without_order.as_bytes(), 1_100),
        WindowsApply::Invalid,
        "a new id in put requires order"
    );
    let bad_order = line_with(lines[2], |object| {
        let order = object
            .get_mut("order")
            .and_then(Value::as_array_mut)
            .expect("order array");
        order[0] = Value::from(1042);
        order[1] = Value::from(1043);
        order.pop();
    });
    assert_eq!(
        feed.apply_json(bad_order.as_bytes(), 1_200),
        WindowsApply::Invalid,
        "order must contain exactly the live ids"
    );
    assert_eq!(feed.view().revision, 1);

    assert_eq!(
        feed.apply_json(lines[2].as_bytes(), 2_000),
        WindowsApply::Accepted
    );
    let snapshot = feed.latest().expect("snapshot");
    assert_eq!(snapshot.seq, 2);
    assert_eq!(snapshot.front_pid, Some(512));
    assert_eq!(snapshot.windows.len(), 7);
    let ids: Vec<u32> = snapshot.windows.iter().map(|window| window.id).collect();
    assert_eq!(ids, vec![1043, 1042, 1044, 1045, 1050, 1051, 1052]);
    assert_eq!((snapshot.windows[1].x, snapshot.windows[1].y), (140, 100));
    assert_eq!((snapshot.windows[1].w, snapshot.windows[1].h), (1100, 720));
    for (index, window) in snapshot.windows.iter().enumerate() {
        assert_eq!(window.z, u32::try_from(index).expect("index fits u32"));
    }
    assert_eq!(snapshot.received_at_ms, 2_000);
    assert!(snapshot.menubar.is_some());
}

#[test]
fn windows_delta_deletes_adds_and_keeps_relative_order() {
    let lines = fixture_lines();
    let feed = WindowsFeed::new();
    for index in [1_usize, 2, 3, 4, 5, 6, 7] {
        assert_eq!(
            feed.apply_json(lines[index].as_bytes(), 1_000 + index as u64),
            WindowsApply::Accepted,
            "line {}",
            index + 1
        );
    }
    let before = feed.latest().expect("snapshot");
    assert_eq!(before.windows[0].id, 1060);
    assert_eq!(before.windows.len(), 8);

    let remove_last = line_with(lines[7], |object| {
        object.insert(String::from("seq"), Value::from(8_u64));
        object.insert(String::from("put"), Value::from(Vec::<Value>::new()));
        object.insert(String::from("del"), serde_json::json!([1060]));
        object.insert(
            String::from("order"),
            serde_json::json!([1042, 1043, 1044, 1045, 1050, 1051, 1052]),
        );
    });
    assert_eq!(
        feed.apply_json(remove_last.as_bytes(), 2_000),
        WindowsApply::Accepted
    );
    let after = feed.latest().expect("snapshot");
    let ids: Vec<u32> = after.windows.iter().map(|window| window.id).collect();
    assert_eq!(ids, vec![1042, 1043, 1044, 1045, 1050, 1051, 1052]);
    assert_eq!(after.windows[0].title.as_deref(), None);
    assert_eq!(after.front_pid, Some(730));

    // Existing-id-only update keeps its slot when order is omitted.
    let update_only = line_with(lines[8], |object| {
        object.insert(String::from("seq"), Value::from(9_u64));
    });
    assert_eq!(
        feed.apply_json(update_only.as_bytes(), 2_100),
        WindowsApply::Accepted
    );
    let updated = feed.latest().expect("snapshot");
    assert_eq!(updated.windows[2].id, 1044);
    assert!(!updated.windows[2].on_screen);
    assert!(updated.windows[2].minimized);
}

#[test]
fn windows_rejects_malformed_messages_and_field_limits() {
    let lines = fixture_lines();
    let feed = WindowsFeed::new();
    assert_eq!(feed.apply_json(b"not json", 1_000), WindowsApply::BadJson);
    assert_eq!(feed.apply_json(b"[]", 1_000), WindowsApply::Invalid);
    assert_eq!(feed.apply_json(b"{}", 1_000), WindowsApply::Invalid);
    let wrong_version = line_with(lines[1], |object| {
        object.insert(String::from("v"), Value::from(1_u64));
    });
    assert_eq!(
        feed.apply_json(wrong_version.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let unknown_type = line_with(lines[1], |object| {
        object.insert(String::from("type"), Value::from("unknown"));
    });
    assert_eq!(
        feed.apply_json(unknown_type.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let extra_field = line_with(lines[1], |object| {
        object.insert(String::from("extra"), Value::from(true));
    });
    assert_eq!(
        feed.apply_json(extra_field.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let duplicate_window = line_with(lines[1], |object| {
        let windows = object
            .get_mut("windows")
            .and_then(Value::as_array_mut)
            .expect("windows array");
        let copy = windows[0].clone();
        windows.push(copy);
    });
    assert_eq!(
        feed.apply_json(duplicate_window.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let empty_app = line_with(lines[1], |object| {
        let windows = object
            .get_mut("windows")
            .and_then(Value::as_array_mut)
            .expect("windows array");
        windows[0]["app"] = Value::from("");
    });
    assert_eq!(
        feed.apply_json(empty_app.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let negative_width = line_with(lines[1], |object| {
        let windows = object
            .get_mut("windows")
            .and_then(Value::as_array_mut)
            .expect("windows array");
        windows[0]["w"] = Value::from(-1_i64);
    });
    assert_eq!(
        feed.apply_json(negative_width.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let bad_menubar = line_with(lines[1], |object| {
        let menubar = object
            .get_mut("menubar")
            .and_then(Value::as_object_mut)
            .expect("menubar object");
        menubar.insert(String::from("h"), Value::from(0_u64));
    });
    assert_eq!(
        feed.apply_json(bad_menubar.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let empty_event_app = line_with(lines[4], |object| {
        object.insert(String::from("app"), Value::from(""));
    });
    assert_eq!(
        feed.apply_json(empty_event_app.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let long_inst = with_inst(lines[0], &"a".repeat(200));
    assert_eq!(
        feed.apply_json(long_inst.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let control_inst = with_inst(lines[0], "bad\u{0007}inst");
    assert_eq!(
        feed.apply_json(control_inst.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    let bad_scale = line_with(lines[1], |object| {
        object.insert(String::from("scale"), Value::from(0.1_f64));
    });
    assert_eq!(
        feed.apply_json(bad_scale.as_bytes(), 1_000),
        WindowsApply::Invalid
    );
    assert_eq!(feed.view().revision, 0);
    assert!(feed.latest().is_none());
    assert_eq!(
        feed.apply_json(&vec![b' '; MAX_WINDOWS_BYTES + 1], 1_000),
        WindowsApply::TooLarge
    );
    assert_eq!(
        feed.apply_json(lines[1].as_bytes(), 1_000),
        WindowsApply::Accepted
    );
}

#[test]
fn windows_staleness_heartbeats_and_events() {
    let lines = fixture_lines();
    let feed = WindowsFeed::new();
    assert_eq!(
        feed.apply_json(lines[0].as_bytes(), 1_000),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 0);
    assert!(feed.is_fresh(1_000));
    assert_eq!(feed.http_snapshot(1_000), None);

    assert_eq!(
        feed.apply_json(lines[1].as_bytes(), 1_100),
        WindowsApply::Accepted
    );
    let snapshot = feed.http_snapshot(1_100).expect("http snapshot");
    assert_eq!(snapshot["seq"], 1);
    assert_eq!(snapshot["t"], 1_767_225_600_012_u64);
    assert_eq!(snapshot["stale"], false);
    assert_eq!(snapshot["age_ms"], 0);
    let fresh_edge = feed.http_snapshot(1_100 + 3_000).expect("http snapshot");
    assert_eq!(fresh_edge["stale"], false);
    assert_eq!(fresh_edge["age_ms"], 3_000);
    let stale = feed.http_snapshot(1_100 + 3_001).expect("http snapshot");
    assert_eq!(stale["stale"], true);
    assert_eq!(stale["age_ms"], 3_001);
    assert!(feed.is_stale(1_100 + 3_001));
    assert!(!feed.is_fresh(1_100 + 3_001));

    assert_eq!(
        feed.apply_json(lines[3].as_bytes(), 10_000),
        WindowsApply::Accepted,
        "heartbeat may skip sequence numbers"
    );
    assert_eq!(feed.view().revision, 2);
    let refreshed = feed.http_snapshot(10_000).expect("http snapshot");
    assert_eq!(refreshed["seq"], 3);
    assert_eq!(
        refreshed["t"], 1_767_225_600_012_u64,
        "hb keeps last snap t"
    );
    assert_eq!(refreshed["stale"], false);
    assert_eq!(refreshed["age_ms"], 0);
    assert_eq!(refreshed["revision"], 2);
    assert_eq!(
        feed.apply_json(lines[3].as_bytes(), 11_000),
        WindowsApply::Accepted,
        "duplicate heartbeat is accepted without changing state"
    );
    assert_eq!(feed.view().revision, 2);
    assert_eq!(
        feed.http_snapshot(11_000).expect("snapshot")["age_ms"],
        1_000
    );
    assert_eq!(feed.http_snapshot(13_001).expect("snapshot")["stale"], true);

    let event = with_seq(lines[4], 10);
    assert_eq!(
        feed.apply_json(event.as_bytes(), 12_000),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 3);
    assert_eq!(
        feed.view().last_event,
        Some(reims_stream::types::WindowEvent::Activate {
            pid: 412,
            bundle: String::from("com.apple.Safari"),
            app: String::from("Safari"),
        })
    );
    assert_eq!(feed.view().last_event_revision, 3);
    let event_snapshot = feed.http_snapshot(12_000).expect("http snapshot");
    assert_eq!(event_snapshot["seq"], 10);
    assert_eq!(event_snapshot["t"], 1_767_225_600_012_u64);
    assert_eq!(event_snapshot["revision"], 3);
    assert_eq!(
        feed.apply_json(event.as_bytes(), 12_100),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 3);
    assert_eq!(feed.view().last_event_revision, 3);

    let delta = with_seq(lines[2], 11);
    assert_eq!(
        feed.apply_json(delta.as_bytes(), 13_000),
        WindowsApply::Accepted
    );
    assert_eq!(feed.view().revision, 4);
    let after_delta = feed.http_snapshot(13_000).expect("http snapshot");
    assert_eq!(after_delta["seq"], 11);
    assert_eq!(after_delta["t"], 1_767_225_600_100_u64);
    assert_eq!(after_delta["revision"], 4);
    assert_eq!(feed.view().last_event_revision, 3);
}

#[test]
fn windows_watch_channel_wakes_only_on_changes() {
    let lines = fixture_lines();
    let feed = WindowsFeed::new();
    let mut receiver = feed.subscribe();
    assert_eq!(receiver.borrow_and_update().revision, 0);

    assert_eq!(
        feed.apply_json(lines[0].as_bytes(), 1_000),
        WindowsApply::Accepted
    );
    assert!(
        receiver.has_changed().expect("watch open"),
        "hello refreshes last_rx"
    );
    let after_hello = receiver.borrow_and_update().clone();
    assert_eq!(after_hello.revision, 0);
    assert_eq!(after_hello.last_rx_unix_ms, 1_000);
    assert!(after_hello.snapshot.is_none());

    assert_eq!(
        feed.apply_json(lines[1].as_bytes(), 2_000),
        WindowsApply::Accepted
    );
    assert!(receiver.has_changed().expect("watch open"));
    let after_snap = receiver.borrow_and_update().clone();
    assert_eq!(after_snap.revision, 1);
    assert_eq!(
        after_snap.snapshot.as_ref().map(|snapshot| snapshot.seq),
        Some(1)
    );
    assert_eq!(after_snap.last_rx_unix_ms, 2_000);

    assert_eq!(
        feed.apply_json(lines[1].as_bytes(), 2_100),
        WindowsApply::Accepted
    );
    assert!(
        !receiver.has_changed().expect("watch open"),
        "duplicate snap does not wake subscribers"
    );

    assert_eq!(
        feed.apply_json(lines[3].as_bytes(), 3_000),
        WindowsApply::Accepted
    );
    assert!(receiver.has_changed().expect("watch open"));
    let after_hb = receiver.borrow_and_update().clone();
    assert_eq!(after_hb.revision, 2);
    assert_eq!(after_hb.last_rx_unix_ms, 3_000);
    assert!(
        std::sync::Arc::ptr_eq(
            &after_snap.snapshot.expect("snap"),
            &after_hb.snapshot.clone().expect("snap"),
        ),
        "heartbeat keeps the same snapshot allocation"
    );
    assert_eq!(feed.latest().map(|snapshot| snapshot.seq), Some(1));

    let delta = with_seq(lines[2], 4);
    assert_eq!(
        feed.apply_json(delta.as_bytes(), 4_000),
        WindowsApply::Accepted
    );
    assert!(receiver.has_changed().expect("watch open"));
    let after_delta = receiver.borrow_and_update().clone();
    assert_eq!(after_delta.revision, 3);
    assert!(!std::sync::Arc::ptr_eq(
        &after_hb.snapshot.expect("snap"),
        &after_delta.snapshot.clone().expect("snap"),
    ));
}

#[tokio::test]
async fn windows_http_errors_and_limits() {
    let fixture = feed_fixture().await;
    let lines = fixture_lines();
    let response = post(fixture.address, b"not json").await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    assert!(response.ends_with("bad json"), "got: {response}");
    let response = post(fixture.address, b"{}").await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    assert!(response.ends_with("invalid"), "got: {response}");
    let big = vec![b' '; MAX_WINDOWS_BYTES + 1];
    let response = post(fixture.address, &big).await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );
    let response = post(fixture.address, lines[1].as_bytes()).await;
    assert!(response.contains("204 No Content"), "got: {response}");

    let gap = with_seq(lines[2], 3);
    let response = post(fixture.address, gap.as_bytes()).await;
    assert!(response.contains("409 Conflict"), "got: {response}");
    assert!(response.contains("application/json"), "got: {response}");
    assert_eq!(
        response_body(response.as_bytes()),
        br#"{"error":"seq_gap"}"#
    );

    let need_snap = with_inst(lines[3], "deadbeef");
    let response = post(fixture.address, need_snap.as_bytes()).await;
    assert!(response.contains("409 Conflict"), "got: {response}");
    assert_eq!(
        response_body(response.as_bytes()),
        br#"{"error":"need_snap"}"#
    );

    let response = post(fixture.address, lines[2].as_bytes()).await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let value = get_json(fixture.address).await;
    assert_eq!(value["seq"], 2);
    assert_eq!(value["revision"], 2);
    let raw = request_bytes(
        fixture.address,
        b"GET /windows?ignored=1 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(
        String::from_utf8_lossy(&raw).contains("200 OK"),
        "query string is ignored like other routes"
    );
}

#[test]
fn windows_config_builder_and_equality() {
    let base = BridgeConfig::new(0, "secret", "share");
    assert!(base.windows_feed.is_none());
    let feed = WindowsFeed::new();
    let with_feed = base.clone().with_windows_feed(Some(feed.clone()));
    assert_eq!(
        with_feed,
        base.clone().with_windows_feed(Some(feed.clone()))
    );
    assert_ne!(with_feed, base.clone());
    assert_ne!(with_feed, base.with_windows_feed(Some(WindowsFeed::new())));
    let rendered = format!("{with_feed:?}");
    assert!(rendered.contains("windows_feed: true"), "{rendered}");
}

proptest! {
    #[test]
    fn windows_arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let feed = WindowsFeed::new();
        let outcome = feed.apply_json(&bytes, 5_000);
        if outcome == WindowsApply::Accepted
            && let Some(snapshot) = feed.latest()
        {
            for (index, window) in snapshot.windows.iter().enumerate() {
                prop_assert_eq!(window.z, u32::try_from(index).unwrap_or(u32::MAX));
            }
        }
    }

    #[test]
    fn windows_fixture_prefixes_keep_invariants(prefix in 0_usize..=16) {
        let lines = fixture_lines();
        let feed = WindowsFeed::new();
        for (index, line) in lines.iter().take(prefix).enumerate() {
            prop_assert_eq!(
                feed.apply_json(line.as_bytes(), 1_000 + index as u64),
                WindowsApply::Accepted
            );
        }
        if let Some(snapshot) = feed.latest() {
            prop_assert!(snapshot.windows.len() <= reims_stream::types::MAX_WINDOWS);
            for (index, window) in snapshot.windows.iter().enumerate() {
                prop_assert_eq!(window.z, u32::try_from(index).unwrap_or(u32::MAX));
            }
        }
        let view = feed.view();
        if view.last_rx_unix_ms != 0 {
            prop_assert!(feed.is_fresh(view.last_rx_unix_ms + 3_000));
            prop_assert!(!feed.is_fresh(view.last_rx_unix_ms + 3_001));
            prop_assert!(feed.is_stale(view.last_rx_unix_ms + 3_001));
        }
    }
}
