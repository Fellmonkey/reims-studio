#![expect(
    clippy::expect_used,
    reason = "fixture and wire assertions must fail loudly with the step named"
)]
//! Fixture-driven tests for the wingeom v2 NDJSON framer, forward
//! decisions and `POST /windows` request framing.

use reims_guest_agent::BridgeClient;
use reims_guest_agent::agent::wingeom::{
    FeedOutput, MAX_ACTIVE_WINDOW_BYTES, MAX_LINE_BYTES, MENUBAR_UNSUPPORTED_BACKOFF,
    MenubarPostGate, NdjsonFramer, WINDOWS_UNSUPPORTED_BACKOFF, WindowsPostGate, WingeomFeed,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../stream/tests/fixtures/wingeom.ndjson"
));

fn frame_all(bytes: &[u8], chunk_size: usize) -> Vec<String> {
    let mut framer = NdjsonFramer::new();
    let mut lines = Vec::new();
    for chunk in bytes.chunks(chunk_size) {
        lines.extend(framer.push(chunk));
    }
    lines
}

fn summary(body: &str) -> Value {
    serde_json::from_str(body).expect("summary is valid JSON")
}

fn run_fixture() -> Vec<(String, FeedOutput)> {
    let mut feed = WingeomFeed::new();
    let lines = frame_all(FIXTURE.as_bytes(), 7);
    assert_eq!(lines.len(), 16, "fixture has 16 NDJSON lines");
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(
            line,
            FIXTURE.lines().nth(index).expect("fixture line"),
            "framer must preserve line {index} verbatim"
        );
    }
    lines
        .into_iter()
        .map(|line| {
            let output = feed.process(&line);
            (line, output)
        })
        .collect()
}

#[test]
fn fixture_replays_with_expected_forward_and_summary_decisions() {
    let outputs = run_fixture();
    let decisions: Vec<bool> = outputs
        .iter()
        .map(|(_, output)| output.post_windows)
        .collect();
    assert!(
        decisions.iter().all(|forward| *forward),
        "every fixture line is a valid v2 envelope and goes to /windows"
    );

    let summaries: Vec<Option<String>> = outputs
        .iter()
        .map(|(_, output)| output.active_window.clone())
        .collect();
    let posted: Vec<usize> = summaries
        .iter()
        .enumerate()
        .filter_map(|(index, body)| body.as_ref().map(|_| index))
        .collect();
    assert_eq!(
        posted,
        vec![1, 2, 5, 7, 10],
        "summaries post on the first snap, on changed deltas, and never twice for the same summary"
    );

    // seq 1 snap: Safari front, 7 windows (including Dock/Control Center).
    let first = summary(summaries[1].as_deref().expect("snap summary"));
    assert_eq!(first["front_pid"], 412);
    assert_eq!(first["name"], "Safari");
    assert_eq!(first["count"], 7);
    assert_eq!(first["sr"], false);
    assert_eq!(first["disp"], json!([1512, 982]));
    assert_eq!(first["t"], 1767225600012_u64);
    assert_eq!(first["wins"][0], json!({"pid": 412, "app": "Safari"}));
    assert_eq!(first["wins"].as_array().expect("wins array").len(), 7);

    // seq 2 delta reorders Notes to the front.
    let second = summary(summaries[2].as_deref().expect("delta summary"));
    assert_eq!(second["front_pid"], 512);
    assert_eq!(second["name"], "Notes");
    assert_eq!(second["count"], 7);
    assert_eq!(second["t"], 1767225600100_u64);
    assert_eq!(second["wins"][0], json!({"pid": 512, "app": "Notes"}));

    // seq 5 delta reorders Safari back to the front (same front_pid as snap).
    let third = summary(summaries[5].as_deref().expect("reorder summary"));
    assert_eq!(third["front_pid"], 412);
    assert_eq!(third["name"], "Safari");
    assert_eq!(third["sr"], false);

    // seq 7 delta adds Demo (new front) and turns Screen Recording on.
    let fourth = summary(summaries[7].as_deref().expect("new-window summary"));
    assert_eq!(fourth["front_pid"], 730);
    assert_eq!(fourth["name"], "Demo");
    assert_eq!(fourth["count"], 8);
    assert_eq!(fourth["sr"], true);

    // seq 8 delta only toggles minimized/on_screen: summary unchanged.
    assert_eq!(summaries[8], None);
    // seq 9 terminate is an event only.
    assert_eq!(summaries[9], None);

    // seq 10 delta deletes Demo and restores Safari.
    let fifth = summary(summaries[10].as_deref().expect("delete summary"));
    assert_eq!(fifth["front_pid"], 412);
    assert_eq!(fifth["name"], "Safari");
    assert_eq!(fifth["count"], 7);
    assert_eq!(fifth["sr"], true);

    // seq 13 delta un-minimizes iTerm2 without changing front/count/order.
    assert_eq!(summaries[13], None);
    // seq 15 keyframe snap has the same summary content (t excluded).
    assert_eq!(summaries[15], None);
}

#[test]
fn framer_handles_chunk_boundaries_crlf_invalid_utf8_and_oversize() {
    let mut framer = NdjsonFramer::new();
    assert!(framer.push(b"{\"a\":1").is_empty(), "partial line held");
    assert_eq!(
        framer.push(b"}\r\n{\"b\":2}\n"),
        vec!["{\"a\":1}", "{\"b\":2}"]
    );
    assert!(framer.push(b"\n\r\n").is_empty(), "blank lines ignored");
    assert!(
        framer.push(b"{\"bad\":\"\xff\"}\n").is_empty(),
        "invalid UTF-8 dropped"
    );
    assert_eq!(framer.push(b"ok\n"), vec!["ok"]);

    let exact = "x".repeat(MAX_LINE_BYTES);
    let mut payload = exact.clone().into_bytes();
    payload.push(b'\n');
    assert_eq!(framer.push(&payload), vec![exact.clone()]);

    // One byte over the cap split across chunks: dropped through newline,
    // and the following line still arrives.
    let mut over = "y".repeat(MAX_LINE_BYTES + 1).into_bytes();
    assert!(framer.push(&over[..1000]).is_empty());
    let tail = [&over[1000..], b"\n", b"after\n"].concat();
    over.clear();
    assert_eq!(framer.push(&tail), vec!["after"]);

    // Incomplete trailing line without newline is never emitted.
    assert!(framer.push(b"no newline yet").is_empty());
}

#[test]
fn legacy_v1_lines_go_to_active_window_only() {
    let mut feed = WingeomFeed::new();
    let line = r#"{"t":1,"sr":false,"front_pid":11,"disp":[800,600],"wins":[{"id":1,"pid":11,"app":"Fake","x":0,"y":0,"w":100,"h":100}]}"#;
    let output = feed.process(line);
    assert!(!output.post_windows);
    assert_eq!(output.active_window.as_deref(), Some(line));

    let huge = format!(
        r#"{{"t":2,"sr":false,"front_pid":11,"disp":[800,600],"wins":[],"pad":"{}"}}"#,
        "p".repeat(MAX_ACTIVE_WINDOW_BYTES)
    );
    let output = feed.process(&huge);
    assert!(!output.post_windows, "oversized legacy line is dropped");
    assert_eq!(output.active_window, None);
}

#[test]
fn invalid_envelopes_are_dropped() {
    let mut feed = WingeomFeed::new();
    for line in [
        "not json",
        "[]",
        r#"{"v":1,"type":"hello","inst":"3fa9c2d1","seq":0,"t":1}"#,
        r#"{"v":2,"type":"unknown","inst":"3fa9c2d1","seq":0,"t":1}"#,
        r#"{"v":2,"type":"hb","inst":"3fa9c2d1","seq":0}"#,
        r#"{"v":2,"type":"hb","inst":"3fa9c2d1","t":1}"#,
        r#"{"v":2,"type":"hb","inst":"","seq":0,"t":1}"#,
        r#"{"v":2,"type":"hb","inst":"3fa9c2\n1","seq":0,"t":1}"#,
        r#"{"t":1,"wins":[]}"#,
    ] {
        let output = feed.process(line);
        assert_eq!(output, FeedOutput::default(), "dropped: {line}");
    }
}

#[test]
fn window_selection_uses_front_layer_zero_window_over_stale_header_pid() {
    let mut feed = WingeomFeed::new();
    let snap = json!({
        "v": 2, "type": "snap", "inst": "3fa9c2d1", "seq": 1, "t": 500,
        "disp": [1744, 984], "scale": 2.0, "front_pid": 206, "sr": false,
        "menubar": null,
        "windows": [
            {"id": 10, "pid": 700, "layer": 20, "z": 0, "bundle": "com.apple.dock",
             "app": "Dock", "x": 0, "y": 900, "w": 1744, "h": 84,
             "on_screen": true, "minimized": false},
            {"id": 11, "pid": 502, "layer": 0, "z": 1, "bundle": "com.apple.Terminal",
             "app": "Terminal", "x": 100, "y": 100, "w": 800, "h": 500,
             "on_screen": true, "minimized": false},
            {"id": 12, "pid": 501, "layer": 0, "z": 2, "bundle": "com.apple.TextEdit",
             "app": "TextEdit", "x": 30, "y": 60, "w": 600, "h": 400,
             "on_screen": false, "minimized": true}
        ]
    });
    let output = feed.process(&snap.to_string());
    assert!(output.post_windows);
    let body = summary(output.active_window.as_deref().expect("summary"));
    assert_eq!(body["front_pid"], 502, "stale header front_pid ignored");
    assert_eq!(body["name"], "Terminal");
    assert_eq!(body["count"], 3);
}

#[test]
fn window_selection_falls_back_to_header_pid_when_no_app_window_is_visible() {
    let mut feed = WingeomFeed::new();
    let snap = json!({
        "v": 2, "type": "snap", "inst": "3fa9c2d1", "seq": 1, "t": 600,
        "disp": [1000, 800], "scale": 1.0, "front_pid": 501, "sr": false,
        "windows": [
            {"id": 12, "pid": 501, "layer": 0, "z": 0, "bundle": "com.apple.TextEdit",
             "app": "TextEdit", "x": 30, "y": 60, "w": 600, "h": 400,
             "on_screen": false, "minimized": true}
        ]
    });
    let output = feed.process(&snap.to_string());
    let body = summary(output.active_window.as_deref().expect("summary"));
    assert_eq!(body["front_pid"], 501);
    assert_eq!(body["name"], "TextEdit");
    assert_eq!(body["count"], 1);
}

#[test]
fn delta_seq_gap_and_duplicates_suspend_summary_until_next_snap() {
    let lines: Vec<&str> = FIXTURE.lines().collect();
    let mut feed = WingeomFeed::new();
    assert!(feed.process(lines[0]).active_window.is_none(), "hello");
    let first = feed.process(lines[1]);
    assert!(first.active_window.is_some(), "snap summary");

    // Duplicate snap (seq 1 again) is ignored for the summary.
    assert!(feed.process(lines[1]).active_window.is_none());
    let delta = feed.process(lines[2]);
    assert_eq!(
        summary(delta.active_window.as_deref().expect("delta summary"))["name"],
        "Notes"
    );
    // Duplicate delta (seq 2 again) is ignored.
    assert!(feed.process(lines[2]).active_window.is_none());

    // seq 5 arrives right after seq 2: a gap drops summary state until snap.
    let gap = feed.process(lines[5]);
    assert!(gap.post_windows, "line still goes to the bridge");
    assert_eq!(gap.active_window, None);
    let still_waiting = feed.process(lines[7]);
    assert!(still_waiting.post_windows);
    assert_eq!(still_waiting.active_window, None);

    // The keyframe snap (seq 15) re-syncs and posts a fresh summary.
    let resync = feed.process(lines[15]);
    assert!(resync.post_windows);
    let body = summary(resync.active_window.as_deref().expect("resync summary"));
    assert_eq!(body["name"], "Safari");
    assert_eq!(body["count"], 7);
}

#[test]
fn new_helper_instance_resets_summary_and_dedup() {
    let mut feed = WingeomFeed::new();
    let snap = |inst: &str, app: &str| {
        json!({
            "v": 2, "type": "snap", "inst": inst, "seq": 1, "t": 10,
            "disp": [800, 600], "scale": 1.0, "front_pid": 7, "sr": false,
            "windows": [
                {"id": 1, "pid": 7, "layer": 0, "z": 0, "bundle": "b",
                 "app": app, "x": 0, "y": 0, "w": 200, "h": 200,
                 "on_screen": true, "minimized": false}
            ]
        })
        .to_string()
    };
    let hello_a = r#"{"v":2,"type":"hello","inst":"aaaaaaaa","seq":0,"t":1,"arch":"x86_64","sr":false,"disp":[800,600],"scale":1.0}"#;
    let hello_b = r#"{"v":2,"type":"hello","inst":"bbbbbbbb","seq":0,"t":2,"arch":"x86_64","sr":false,"disp":[800,600],"scale":1.0}"#;
    assert!(feed.process(hello_a).active_window.is_none());
    let first = feed.process(&snap("aaaaaaaa", "Alpha"));
    assert_eq!(
        summary(first.active_window.as_deref().expect("a summary"))["name"],
        "Alpha"
    );
    assert!(feed.process(hello_b).active_window.is_none());
    let second = feed.process(&snap("bbbbbbbb", "Alpha"));
    assert!(
        second.active_window.is_some(),
        "a new instance reposts even an identical summary"
    );
}

#[test]
fn delta_put_without_order_rejects_new_ids_but_applies_replacements() {
    let mut feed = WingeomFeed::new();
    let snap = json!({
        "v": 2, "type": "snap", "inst": "3fa9c2d1", "seq": 1, "t": 10,
        "disp": [900, 700], "scale": 1.0, "front_pid": 7, "sr": false,
        "windows": [
            {"id": 1, "pid": 7, "layer": 0, "z": 0, "bundle": "a",
             "app": "Alpha", "x": 0, "y": 0, "w": 200, "h": 200,
             "on_screen": true, "minimized": false}
        ]
    });
    assert!(feed.process(&snap.to_string()).active_window.is_some());

    // Geometry-only change: summary content is unchanged, so no post.
    let move_delta = json!({
        "v": 2, "type": "delta", "inst": "3fa9c2d1", "seq": 2, "t": 20,
        "disp": [900, 700], "scale": 1.0, "front_pid": 7, "sr": false,
        "menubar": null, "put": [
            {"id": 1, "pid": 7, "layer": 0, "z": 0, "bundle": "a",
             "app": "Alpha", "x": 40, "y": 50, "w": 300, "h": 250,
             "on_screen": true, "minimized": false}
        ], "del": []
    });
    let moved = feed.process(&move_delta.to_string());
    assert!(moved.post_windows);
    assert_eq!(moved.active_window, None);

    // New id without an order list is invalid: summary state is dropped.
    let bad_delta = json!({
        "v": 2, "type": "delta", "inst": "3fa9c2d1", "seq": 3, "t": 30,
        "disp": [900, 700], "scale": 1.0, "front_pid": 8, "sr": false,
        "menubar": null, "put": [
            {"id": 2, "pid": 8, "layer": 0, "z": 0, "bundle": "b",
             "app": "Beta", "x": 0, "y": 0, "w": 200, "h": 200,
             "on_screen": true, "minimized": false}
        ], "del": []
    });
    let invalid = feed.process(&bad_delta.to_string());
    assert!(invalid.post_windows, "the bridge decides on invalid deltas");
    assert_eq!(invalid.active_window, None);
    // The following valid-shaped delta still has no summary (needs a snap).
    let after = json!({
        "v": 2, "type": "delta", "inst": "3fa9c2d1", "seq": 4, "t": 40,
        "disp": [900, 700], "scale": 1.0, "front_pid": 8, "sr": false,
        "menubar": null, "put": [], "del": []
    });
    assert_eq!(feed.process(&after.to_string()).active_window, None);
}

#[test]
fn summary_body_stays_within_the_legacy_active_window_cap() {
    let mut feed = WingeomFeed::new();
    let long_app = format!("App{}", "x".repeat(97));
    let windows: Vec<Value> = (0..256)
        .map(|index| {
            json!({
                "id": index + 1, "pid": 100 + index, "layer": 0,
                "z": index, "bundle": "com.example.pad",
                "app": long_app, "x": 0, "y": 0, "w": 100, "h": 100,
                "on_screen": true, "minimized": false
            })
        })
        .collect();
    let snap = json!({
        "v": 2, "type": "snap", "inst": "3fa9c2d1", "seq": 1, "t": 77,
        "disp": [2000, 1200], "scale": 2.0, "front_pid": 100, "sr": false,
        "windows": windows
    });
    let output = feed.process(&snap.to_string());
    let body = output.active_window.expect("summary");
    assert!(
        body.len() <= MAX_ACTIVE_WINDOW_BYTES,
        "summary {} bytes exceeds legacy cap {MAX_ACTIVE_WINDOW_BYTES}",
        body.len()
    );
    let parsed = summary(&body);
    assert_eq!(parsed["count"], 256, "total count survives wins trimming");
    let wins = parsed["wins"].as_array().expect("wins array");
    assert!(!wins.is_empty() && wins.len() < 256, "wins trimmed to fit");
    assert_eq!(wins[0]["pid"], 100);
}

#[test]
fn windows_post_gate_backs_off_only_for_missing_route_or_disabled_feed() {
    let mut gate = WindowsPostGate::new();
    let start = Instant::now();
    assert!(gate.allow(start), "open initially");

    gate.record(start, Some(404));
    assert!(!gate.allow(start + Duration::from_secs(1)));
    assert!(!gate.allow(start + WINDOWS_UNSUPPORTED_BACKOFF - Duration::from_millis(1)));
    assert!(gate.allow(start + WINDOWS_UNSUPPORTED_BACKOFF));
    // The expired window cleared the pause; recording success keeps it open.
    gate.record(start + WINDOWS_UNSUPPORTED_BACKOFF, None);
    assert!(gate.allow(start + WINDOWS_UNSUPPORTED_BACKOFF));

    gate.record(start, Some(503));
    assert!(!gate.allow(start + Duration::from_secs(2)));
    assert!(gate.allow(start + WINDOWS_UNSUPPORTED_BACKOFF));

    for status in [Some(204), Some(400), Some(409), Some(413), Some(401), None] {
        gate.record(start, status);
        assert!(
            gate.allow(start),
            "status {status:?} must not pause posting"
        );
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
    use tokio::io::AsyncReadExt as _;
    let mut raw = Vec::new();
    let mut buffer = [0_u8; 4096];
    let header_end;
    loop {
        let count = stream.read(&mut buffer).await.expect("read headers");
        assert!(count > 0, "connection closed before headers");
        raw.extend_from_slice(&buffer[..count]);
        if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            header_end = position + 4;
            break;
        }
    }
    let head = String::from_utf8(raw[..header_end].to_vec()).expect("utf8 head");
    let content_length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while raw.len() < header_end + content_length {
        let count = stream.read(&mut buffer).await.expect("read body");
        assert!(count > 0, "connection closed before body");
        raw.extend_from_slice(&buffer[..count]);
    }
    (head, raw[header_end..header_end + content_length].to_vec())
}

#[tokio::test]
async fn post_windows_frames_one_json_line_with_bearer_token_and_maps_status() {
    use tokio::io::AsyncWriteExt as _;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener");
    let address = listener.local_addr().expect("listener address");
    let server = tokio::spawn(async move {
        let mut seen = Vec::new();
        for (status, reason, body) in [
            (204_u16, "No Content", ""),
            (409, "Conflict", r#"{"error":"seq_gap"}"#),
        ] {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let request = read_http_request(&mut stream).await;
            seen.push(request);
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("write response");
        }
        seen
    });

    let client = BridgeClient::loopback(address, "secret");
    let line = r#"{"v":2,"type":"hb","inst":"3fa9c2d1","seq":3,"t":1767225601000}"#;
    client.post_windows(line).await.expect("204 accepted");
    let error = client
        .post_windows(line)
        .await
        .expect_err("409 is an error");
    assert_eq!(error.status(), Some(409));

    let seen = server.await.expect("server task");
    assert_eq!(seen.len(), 2);
    for (head, body) in &seen {
        assert!(head.starts_with("POST /windows HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("Authorization: Bearer secret\r\n"), "{head}");
        assert!(
            head.contains(&format!("Content-Length: {}\r\n", line.len())),
            "{head}"
        );
        assert!(head.contains("Connection: close\r\n"), "{head}");
        assert!(
            !head.to_ascii_lowercase().contains("transfer-encoding"),
            "{head}"
        );
        assert_eq!(body.as_slice(), line.as_bytes());
    }
}

fn menubar_line(inst: &str, seq: u64, app: &str) -> String {
    json!({
        "v": 1,
        "type": "menubar",
        "inst": inst,
        "seq": seq,
        "t": 1_767_225_600_012_u64,
        "pid": 412,
        "bundle": "com.apple.Terminal",
        "app": app,
        "menus": [{
            "title": "File",
            "enabled": true,
            "items": [{
                "title": "New Window",
                "enabled": true,
                "shortcut": "⇧⌘N"
            }]
        }]
    })
    .to_string()
}

#[test]
fn menubar_lines_forward_independently_of_window_tracker() {
    let lines: Vec<&str> = FIXTURE.lines().collect();
    let mut feed = WingeomFeed::new();
    assert!(feed.process(lines[0]).active_window.is_none(), "hello");
    let snap = feed.process(lines[1]);
    assert!(snap.post_windows);
    assert!(!snap.post_menubar);
    let first_summary = summary(snap.active_window.as_deref().expect("snap summary"));
    assert_eq!(first_summary["name"], "Safari");

    // The menu feed has its own sequence: seq 1 is independent of the window
    // sequence and must not advance or reset the tracker.
    let menu = menubar_line("3fa9c2d1", 1, "Terminal");
    let output = feed.process(&menu);
    assert!(output.post_menubar, "menu line goes to /menubar");
    assert!(!output.post_windows, "menu line never goes to /windows");
    assert_eq!(output.active_window, None, "menu line has no summary");

    // A duplicate menu seq is still forwarded raw; the bridge decides.
    let duplicate = feed.process(&menu);
    assert!(duplicate.post_menubar);
    assert_eq!(duplicate.active_window, None);

    let delta = feed.process(lines[2]);
    assert!(delta.post_windows);
    assert!(!delta.post_menubar);
    let delta_summary = summary(delta.active_window.as_deref().expect("delta summary"));
    assert_eq!(
        delta_summary["name"], "Notes",
        "window tracker continued at seq 2 after the menu lines"
    );
    assert_eq!(delta_summary["count"], 7);

    // A v2 line never sets post_menubar.
    assert!(
        lines
            .iter()
            .skip(10)
            .all(|line| !feed.process(line).post_menubar),
        "v2 fixture lines stay on /windows"
    );
}

#[test]
fn menubar_invalid_and_oversized_lines_are_dropped() {
    let mut feed = WingeomFeed::new();
    let valid = menubar_line("3fa9c2d1", 1, "Terminal");
    let recognized = feed.process(&valid);
    assert!(recognized.post_menubar);
    assert!(!recognized.post_windows);
    assert_eq!(recognized.active_window, None);

    // Only the envelope is checked here; the bridge owns full validation.
    let minimal = r#"{"v":1,"type":"menubar"}"#;
    let output = feed.process(minimal);
    assert!(output.post_menubar, "basic v1/menubar object is recognized");
    assert!(!output.post_windows);

    for line in [
        r#"{"v":1,"type":"hello","inst":"3fa9c2d1","seq":0,"t":1}"#,
        r#"{"v":2,"type":"menubar","inst":"3fa9c2d1","seq":1,"t":1}"#,
        r#"{"v":1,"type":"menubar""#,
        r#"[{"v":1,"type":"menubar"}]"#,
        r#""menubar""#,
    ] {
        assert_eq!(feed.process(line), FeedOutput::default(), "dropped: {line}");
    }

    let oversized = format!(
        r#"{{"v":1,"type":"menubar","pad":"{}"}}"#,
        "p".repeat(MAX_LINE_BYTES)
    );
    assert!(oversized.len() > MAX_LINE_BYTES);
    assert_eq!(
        feed.process(&oversized),
        FeedOutput::default(),
        "oversized menu line is dropped"
    );
}

#[test]
fn menubar_post_gate_backs_off_only_for_missing_route_or_disabled_feed() {
    assert_eq!(MENUBAR_UNSUPPORTED_BACKOFF, WINDOWS_UNSUPPORTED_BACKOFF);
    let mut gate = MenubarPostGate::new();
    let start = Instant::now();
    assert!(gate.allow(start), "open initially");

    gate.record(start, Some(404));
    assert!(!gate.allow(start + Duration::from_secs(1)));
    assert!(!gate.allow(start + MENUBAR_UNSUPPORTED_BACKOFF - Duration::from_millis(1)));
    assert!(gate.allow(start + MENUBAR_UNSUPPORTED_BACKOFF));
    gate.record(start + MENUBAR_UNSUPPORTED_BACKOFF, None);
    assert!(gate.allow(start + MENUBAR_UNSUPPORTED_BACKOFF));

    gate.record(start, Some(503));
    assert!(!gate.allow(start + Duration::from_secs(2)));
    assert!(gate.allow(start + MENUBAR_UNSUPPORTED_BACKOFF));

    for status in [Some(204), Some(400), Some(409), Some(413), Some(401), None] {
        gate.record(start, status);
        assert!(
            gate.allow(start),
            "status {status:?} must not pause posting"
        );
    }
}

#[tokio::test]
async fn post_menubar_frames_one_json_line_with_bearer_token_and_maps_status() {
    use tokio::io::AsyncWriteExt as _;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener");
    let address = listener.local_addr().expect("listener address");
    let server = tokio::spawn(async move {
        let mut seen = Vec::new();
        for (status, reason, body) in [
            (204_u16, "No Content", ""),
            (409, "Conflict", r#"{"error":"stale_seq"}"#),
        ] {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let request = read_http_request(&mut stream).await;
            seen.push(request);
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("write response");
        }
        seen
    });

    let client = BridgeClient::loopback(address, "secret");
    let line = menubar_line("3fa9c2d1", 1, "Terminal");
    client.post_menubar(&line).await.expect("204 accepted");
    let error = client
        .post_menubar(&line)
        .await
        .expect_err("409 is an error");
    assert_eq!(error.status(), Some(409));

    let seen = server.await.expect("server task");
    assert_eq!(seen.len(), 2);
    for (head, body) in &seen {
        assert!(head.starts_with("POST /menubar HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("Authorization: Bearer secret\r\n"), "{head}");
        assert!(
            head.contains(&format!("Content-Length: {}\r\n", line.len())),
            "{head}"
        );
        assert!(head.contains("Connection: close\r\n"), "{head}");
        assert!(
            !head.to_ascii_lowercase().contains("transfer-encoding"),
            "{head}"
        );
        assert_eq!(body.as_slice(), line.as_bytes());
    }
}
