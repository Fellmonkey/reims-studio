//! `/menubar` v1 route, validation, sequence and feed tests.

use std::net::SocketAddr;

use proptest::prelude::*;
use serde_json::{Value, json};

use super::fixture::{fixture, http_request, request, request_bytes, response_body};
use crate::{BridgeConfig, BridgeError, MAX_MENUBAR_BYTES, MenubarApply, MenubarFeed, serve_on};

fn menu_line(inst: &str, seq: u64) -> String {
    json!({
        "v": 1,
        "type": "menubar",
        "inst": inst,
        "seq": seq,
        "t": 1_767_225_600_012_u64,
        "pid": 412,
        "bundle": "com.apple.Terminal",
        "app": "Terminal",
        "menus": [
            {
                "title": "File",
                "enabled": true,
                "items": [
                    {
                        "title": "New Window",
                        "enabled": true,
                        "shortcut": "⇧⌘N"
                    },
                    {
                        "title": "",
                        "enabled": false,
                        "children": [
                            {
                                "title": "Open…",
                                "enabled": true,
                                "shortcut": "⌘O"
                            }
                        ]
                    }
                ]
            },
            {
                "title": "Help",
                "enabled": true,
                "items": []
            }
        ]
    })
    .to_string()
}

fn line_with(update: impl FnOnce(&mut serde_json::Map<String, Value>)) -> String {
    let mut value: Value = serde_json::from_str(&menu_line("3fa9c2d1", 1)).expect("menu line");
    update(value.as_object_mut().expect("object"));
    value.to_string()
}

struct FeedFixture {
    _directory: tempfile::TempDir,
    address: SocketAddr,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
    feed: MenubarFeed,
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
    let feed = MenubarFeed::new();
    let config = BridgeConfig::new(0, "secret", share).with_menubar_feed(Some(feed.clone()));
    let server = tokio::spawn(serve_on(listener, config));
    FeedFixture {
        _directory: directory,
        address,
        server,
        feed,
    }
}

async fn post(address: SocketAddr, body: &[u8]) -> String {
    request(address, &http_request("POST", "/menubar", body)).await
}

async fn get_json(address: SocketAddr) -> Value {
    let raw = request_bytes(address, &http_request("GET", "/menubar", b"")).await;
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("200 OK"), "got: {text}");
    serde_json::from_slice(response_body(&raw)).expect("GET /menubar JSON")
}

#[tokio::test]
async fn menubar_routes_answer_503_without_a_configured_feed() {
    let fixture = fixture().await;
    for response in [
        request(fixture.address, &http_request("GET", "/menubar", b"")).await,
        request(fixture.address, &http_request("POST", "/menubar", b"{}")).await,
    ] {
        assert!(
            response.contains("503 Service Unavailable"),
            "got: {response}"
        );
        assert!(
            response.ends_with("menubar feed disabled"),
            "got: {response}"
        );
    }
}

#[tokio::test]
async fn menubar_requires_the_bridge_bearer_token() {
    let fixture = feed_fixture().await;
    for raw in [
        b"GET /menubar HTTP/1.1\r\nHost: localhost\r\n\r\n".as_slice(),
        b"POST /menubar HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}".as_slice(),
        b"GET /menubar HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\r\n"
            .as_slice(),
    ] {
        let response = request(fixture.address, raw).await;
        assert!(response.contains("401 Unauthorized"), "got: {response}");
    }
    let response = request(fixture.address, &http_request("GET", "/menubar", b"")).await;
    assert!(response.contains("404 Not Found"), "got: {response}");
    assert!(response.ends_with("not reported"), "got: {response}");
    assert!(fixture.feed.latest().is_none());
}

#[tokio::test]
async fn menubar_snapshot_round_trips_through_http() {
    let fixture = feed_fixture().await;
    let response = post(fixture.address, menu_line("3fa9c2d1", 1).as_bytes()).await;
    assert!(response.contains("204 No Content"), "got: {response}");
    let value = get_json(fixture.address).await;
    assert_eq!(value["v"], 1);
    assert_eq!(value["inst"], "3fa9c2d1");
    assert_eq!(value["seq"], 1);
    assert_eq!(value["t"], 1_767_225_600_012_u64);
    assert_eq!(value["pid"], 412);
    assert_eq!(value["bundle"], "com.apple.Terminal");
    assert_eq!(value["app"], "Terminal");
    assert_eq!(value["stale"], false);
    assert_eq!(value["revision"], 1);
    let age = value["age_ms"].as_u64().expect("age_ms is a number");
    assert!(age < 30_000, "age_ms must be host-clock small: {age}");
    assert!(value.get("received_at_ms").is_none());
    let menus = value["menus"].as_array().expect("menus array");
    assert_eq!(menus.len(), 2);
    assert_eq!(menus[0]["title"], "File");
    assert_eq!(menus[0]["enabled"], true);
    assert_eq!(menus[0]["items"][0]["title"], "New Window");
    assert_eq!(menus[0]["items"][0]["shortcut"], "⇧⌘N");
    assert!(menus[0]["items"][0].get("children").is_none());
    assert_eq!(menus[0]["items"][1]["title"], "");
    assert_eq!(menus[0]["items"][1]["enabled"], false);
    assert!(menus[0]["items"][1].get("shortcut").is_none());
    assert_eq!(menus[0]["items"][1]["children"][0]["title"], "Open…");
    assert_eq!(menus[0]["items"][1]["children"][0]["shortcut"], "⌘O");
    assert_eq!(menus[1]["items"], json!([]));

    let query = request_bytes(
        fixture.address,
        b"GET /menubar?ignored=1 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n\r\n",
    )
    .await;
    assert!(
        String::from_utf8_lossy(&query).contains("200 OK"),
        "query string is ignored like other routes"
    );
}

#[tokio::test]
async fn menubar_rejects_bad_json_schema_oversize_and_stale_sequences() {
    let fixture = feed_fixture().await;
    assert_eq!(
        fixture.feed.apply_json(b"not json", 1_000),
        MenubarApply::BadJson
    );
    let response = post(fixture.address, b"not json").await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    assert!(response.ends_with("bad json"), "got: {response}");

    let response = post(fixture.address, b"{}").await;
    assert!(response.contains("400 Bad Request"), "got: {response}");
    assert!(response.ends_with("invalid"), "got: {response}");

    let big = vec![b' '; MAX_MENUBAR_BYTES + 1];
    let response = post(fixture.address, &big).await;
    assert!(
        response.contains("413 Payload Too Large"),
        "got: {response}"
    );

    let mut invalid_lines = vec![
        line_with(|object| {
            object.insert(String::from("v"), json!(2));
        }),
        line_with(|object| {
            object.insert(String::from("v"), json!(1));
            object.insert(String::from("type"), json!("windows"));
        }),
        line_with(|object| {
            object.insert(String::from("extra"), json!(true));
        }),
        line_with(|object| {
            object.remove("seq");
        }),
        line_with(|object| {
            object.insert(String::from("inst"), json!("not-hex!"));
        }),
        line_with(|object| {
            object.insert(String::from("inst"), json!("3fa9c2d1a"));
        }),
        line_with(|object| {
            object.insert(String::from("seq"), json!(0));
        }),
        line_with(|object| {
            object.insert(String::from("pid"), json!(0));
        }),
        line_with(|object| {
            object.insert(String::from("app"), json!(""));
        }),
        line_with(|object| {
            object.insert(String::from("app"), json!("Term\ninal"));
        }),
        line_with(|object| {
            object.insert(String::from("bundle"), json!("b".repeat(129)));
        }),
        line_with(|object| {
            object["menus"][0]
                .as_object_mut()
                .expect("menu")
                .insert(String::from("extra"), json!(1));
        }),
        line_with(|object| {
            object["menus"][0]["items"][0]
                .as_object_mut()
                .expect("item")
                .insert(String::from("extra"), json!(1));
        }),
        line_with(|object| {
            object["menus"][0]["items"][0]["title"] = json!("t".repeat(129));
        }),
        line_with(|object| {
            object["menus"][0]["items"][0]["shortcut"] = json!("s".repeat(33));
        }),
        line_with(|object| {
            object["menus"][0]["items"][0]["title"] = json!("bad\u{7}title");
        }),
    ];
    let too_many_menus: Vec<Value> = (0..33)
        .map(|index| json!({"title": format!("M{index}"), "enabled": true, "items": []}))
        .collect();
    invalid_lines.push(line_with(|object| {
        object.insert(String::from("menus"), json!(too_many_menus));
    }));
    let too_many_items: Vec<Value> = (0..513)
        .map(|_| json!({"title": "item", "enabled": true}))
        .collect();
    invalid_lines.push(line_with(|object| {
        object.insert(
            String::from("menus"),
            json!([{"title": "File", "enabled": true, "items": too_many_items}]),
        );
    }));
    let mut deep = json!({"title": "level", "enabled": true});
    for _ in 0..4 {
        deep = json!({
            "title": "level",
            "enabled": true,
            "children": [deep]
        });
    }
    invalid_lines.push(line_with(|object| {
        object.insert(
            String::from("menus"),
            json!([{"title": "File", "enabled": true, "items": [deep]}]),
        );
    }));
    for line in &invalid_lines {
        let response = post(fixture.address, line.as_bytes()).await;
        assert!(
            response.contains("400 Bad Request"),
            "expected 400 for {line}, got: {response}"
        );
        assert!(response.ends_with("invalid"), "got: {response}");
    }
    assert!(
        fixture.feed.latest().is_none(),
        "nothing invalid was stored"
    );

    // Empty menu titles are allowed (separators and some system menus).
    let empty_titles = line_with(|object| {
        object["menus"] = json!([{
            "title": "",
            "enabled": true,
            "items": [{"title": "", "enabled": false}]
        }]);
    });
    let response = post(fixture.address, empty_titles.as_bytes()).await;
    assert!(response.contains("204 No Content"), "got: {response}");

    // Sequence acceptance: same instance must advance, gaps are full snapshots.
    let base = feed_fixture().await;
    let response = post(base.address, menu_line("aaaaaaaa", 5).as_bytes()).await;
    assert!(response.contains("204 No Content"), "got: {response}");
    for seq in [5, 4, 1] {
        let response = post(base.address, menu_line("aaaaaaaa", seq).as_bytes()).await;
        assert!(
            response.contains("409 Conflict"),
            "seq {seq} must be stale: {response}"
        );
        assert!(response.contains("application/json"), "got: {response}");
        assert_eq!(
            response_body(response.as_bytes()),
            br#"{"error":"stale_seq"}"#
        );
    }
    let response = post(base.address, menu_line("aaaaaaaa", 9).as_bytes()).await;
    assert!(
        response.contains("204 No Content"),
        "gap accepted: {response}"
    );
    let response = post(base.address, menu_line("bbbbbbbb", 1).as_bytes()).await;
    assert!(
        response.contains("204 No Content"),
        "new instance resets the watermark: {response}"
    );
    let value = get_json(base.address).await;
    assert_eq!(value["inst"], "bbbbbbbb");
    assert_eq!(value["seq"], 1);
    assert_eq!(value["revision"], 3);
}

#[test]
fn menubar_feed_view_tracks_revision_identity_staleness_and_watch() {
    let feed = MenubarFeed::new();
    assert_eq!(feed.view().revision, 0);
    assert!(feed.view().snapshot.is_none());
    assert_eq!(feed.view().age_ms(1_000), None);
    assert!(feed.is_stale(1_000));
    assert_eq!(feed.http_snapshot(1_000), None);

    let mut receiver = feed.subscribe();
    assert!(!receiver.has_changed().expect("watch open"));
    assert_eq!(
        feed.apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 10_000),
        MenubarApply::Accepted
    );
    assert!(receiver.has_changed().expect("watch open"));
    let view = receiver.borrow_and_update().clone();
    assert_eq!(view.revision, 1);
    assert_eq!(view.last_rx_unix_ms, 10_000);
    assert_eq!(view.snapshot.as_ref().map(|snapshot| snapshot.seq), Some(1));
    assert_eq!(
        view.snapshot
            .as_ref()
            .map(|snapshot| snapshot.received_at_ms),
        Some(10_000)
    );
    assert_eq!(feed.latest().map(|snapshot| snapshot.seq), Some(1));
    assert!(feed.is_fresh(13_000));
    assert!(!feed.is_stale(13_000), "exactly 3 s is still fresh");
    assert!(feed.is_stale(13_001));
    assert_eq!(view.age_ms(10_250), Some(250));

    let rejected = feed.apply_json(menu_line("3fa9c2d1", 1).as_bytes(), 11_000);
    assert_eq!(rejected, MenubarApply::StaleSeq);
    assert!(!receiver.has_changed().expect("watch open"));
    assert_eq!(feed.view().revision, 1);

    assert_eq!(
        feed.apply_json(menu_line("3fa9c2d1", 2).as_bytes(), 12_000),
        MenubarApply::Accepted
    );
    assert_eq!(feed.view().revision, 2);
    let value = feed.http_snapshot(15_001).expect("http snapshot");
    assert_eq!(value["v"], 1);
    assert_eq!(value["seq"], 2);
    assert_eq!(value["stale"], true);
    assert_eq!(value["age_ms"], 3_001);
    assert_eq!(value["revision"], 2);

    let default = MenubarFeed::default();
    assert_eq!(default.view().revision, 0);
    assert_ne!(MenubarFeed::new(), MenubarFeed::new());
}

#[test]
fn menubar_config_builder_and_equality() {
    let base = BridgeConfig::new(0, "secret", "share");
    assert!(base.menubar_feed.is_none());
    let feed = MenubarFeed::new();
    let with_feed = base.clone().with_menubar_feed(Some(feed.clone()));
    assert_eq!(
        with_feed,
        base.clone().with_menubar_feed(Some(feed.clone()))
    );
    assert_ne!(with_feed, base.clone());
    assert_ne!(with_feed, base.with_menubar_feed(Some(MenubarFeed::new())));
    let rendered = format!("{with_feed:?}");
    assert!(rendered.contains("menubar_feed: true"), "{rendered}");
}

proptest! {
    #[test]
    fn menubar_arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let feed = MenubarFeed::new();
        let outcome = feed.apply_json(&bytes, 5_000);
        if outcome == MenubarApply::Accepted
            && let Some(snapshot) = feed.latest()
        {
            prop_assert_eq!(snapshot.inst.len(), 8);
            prop_assert!(snapshot.seq > 0);
            prop_assert!(snapshot.pid > 0);
        }
    }
}
