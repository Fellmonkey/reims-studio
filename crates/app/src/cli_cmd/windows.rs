//! `windows list [--vm <name>]`: read-only view of the guest's window
//! list from the guest bridge `/windows` v2 feed.
//!
//! Local-only: the command reads `vms/<vm>/bridge.port` and
//! `vms/<vm>/bridge.token` and asks the per-VM bridge on loopback, so it
//! never travels over the GUI pipe and works the same with or without a
//! running launcher window as long as the VM's bridge is up. The bridge
//! returns the full merged snapshot (`v`, `seq`, `inst`, `disp`, `scale`,
//! `front_pid`, `windows`, `stale`, `age_ms`, `revision`); the structured
//! payload is that object verbatim plus `vm`, and the human rendering
//! lists each window with its app/title, bundle or pid, geometry and
//! on-screen/minimized/front flags.

use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value};

use super::{CmdOutcome, Flags, target_vm};

/// Overall loopback budget: the bridge answers from its in-memory feed,
/// so a slow or absent bridge fails fast instead of stalling `--cli`.
const WINDOWS_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// Upper bound on the `/windows` response body we are willing to read:
/// generous for a 256-window snapshot with titles, bounded against a
/// hostile or broken peer.
pub(super) const MAX_WINDOWS_RESPONSE_BYTES: u64 = 512 * 1024;

pub(super) fn windows_list_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let vm = target_vm(flags);
    let port_file = crate::settings::bridge_port_file(root, vm);
    if !port_file.is_file() {
        return CmdOutcome::fail(format!(
            "guest bridge is not running for VM {vm}; start the VM first \
             (vms/{vm}/bridge.port is missing)"
        ));
    }
    let token_path = root.join("vms").join(vm).join("bridge.token");
    let token = std::fs::read_to_string(&token_path)
        .ok()
        .and_then(|text| crate::bridge::read_bridge_token_text(&text));
    let Some(token) = token else {
        return CmdOutcome::fail(format!(
            "guest bridge is not running for VM {vm}; start the VM first"
        ));
    };
    let port = crate::bridge_port_for(root, vm);
    let agent = crate::http::loopback_agent(WINDOWS_REQUEST_TIMEOUT);
    let mut response = match agent
        .get(&format!("http://127.0.0.1:{port}/windows"))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(status)) => {
            return CmdOutcome::fail(http_failure(vm, status));
        }
        Err(error) => {
            return CmdOutcome::fail(format!(
                "guest bridge is not running for VM {vm}; start the VM first \
                 (127.0.0.1:{port}: {error})"
            ));
        }
    };
    let bytes = match response
        .body_mut()
        .with_config()
        .limit(MAX_WINDOWS_RESPONSE_BYTES)
        .read_to_vec()
    {
        Ok(bytes) => bytes,
        Err(ureq::Error::BodyExceedsLimit(_)) => {
            return CmdOutcome::fail(format!(
                "guest bridge /windows response for VM {vm} is too large \
                 (over {MAX_WINDOWS_RESPONSE_BYTES} bytes)"
            ));
        }
        Err(error) => {
            return CmdOutcome::fail(format!(
                "cannot read guest bridge /windows response for VM {vm}: {error}"
            ));
        }
    };
    let Ok(body) = std::str::from_utf8(&bytes) else {
        return CmdOutcome::fail(format!(
            "guest bridge /windows response for VM {vm} is not valid UTF-8"
        ));
    };
    let mut snapshot: Map<String, Value> = match serde_json::from_str(body) {
        Ok(Value::Object(snapshot)) => snapshot,
        Ok(_) => {
            return CmdOutcome::fail(format!(
                "guest bridge /windows response for VM {vm} is not a JSON object"
            ));
        }
        Err(error) => {
            return CmdOutcome::fail(format!(
                "guest bridge /windows response for VM {vm} is not valid JSON: {error}"
            ));
        }
    };
    if !snapshot.get("windows").is_some_and(Value::is_array) {
        return CmdOutcome::fail(format!(
            "guest bridge /windows response for VM {vm} has no windows list"
        ));
    }
    let human = render_windows(vm, &snapshot);
    snapshot.insert(String::from("vm"), Value::String(vm.to_owned()));
    CmdOutcome::ok(Value::Object(snapshot), human)
}

/// Human explanation for a non-2xx `/windows` reply.
fn http_failure(vm: &str, status: u16) -> String {
    match status {
        401 | 403 => format!("guest bridge rejected the token for VM {vm} (HTTP {status})"),
        404 => format!(
            "guest bridge has no window snapshot for VM {vm} yet \
             (the guest agent has not reported)"
        ),
        503 => format!("guest bridge /windows feed is disabled for VM {vm} (HTTP {status})"),
        other => format!("guest bridge /windows request for VM {vm} failed with HTTP {other}"),
    }
}

/// Renders the snapshot for human output: a header with the window count,
/// a stale warning when the feed has gone quiet, then one line per window.
fn render_windows(vm: &str, snapshot: &Map<String, Value>) -> String {
    let windows = snapshot
        .get("windows")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut lines = vec![format!("Windows in VM {vm}: {}", windows.len())];
    if snapshot.get("stale").and_then(Value::as_bool) == Some(true) {
        let age = snapshot.get("age_ms").and_then(Value::as_u64).unwrap_or(0);
        lines.push(format!(
            "Warning: snapshot is stale (last guest update {age} ms ago); \
             the guest agent may not be reporting."
        ));
    }
    let front_pid = snapshot.get("front_pid").and_then(Value::as_i64);
    for window in windows {
        lines.push(render_window(window, front_pid));
    }
    lines.join("\n")
}

/// One human line for a window entry: app (and title), bundle or pid,
/// `WxH+X+Y` geometry, and the on-screen/minimized/front flags.
fn render_window(window: &Value, front_pid: Option<i64>) -> String {
    let text = |key: &str| window.get(key).and_then(Value::as_str);
    let number = |key: &str| window.get(key).and_then(Value::as_i64);
    let app = text("app").filter(|value| !value.is_empty()).unwrap_or("?");
    let label = match text("title").filter(|title| !title.is_empty() && *title != app) {
        Some(title) => format!("{app} — {title}"),
        None => app.to_owned(),
    };
    let identity = match text("bundle").filter(|bundle| !bundle.is_empty()) {
        Some(bundle) => bundle.to_owned(),
        None => match number("pid") {
            Some(pid) => format!("pid {pid}"),
            None => String::from("pid ?"),
        },
    };
    let geometry = format!(
        "{}x{}+{}+{}",
        number("w").unwrap_or(0),
        number("h").unwrap_or(0),
        number("x").unwrap_or(0),
        number("y").unwrap_or(0)
    );
    let mut flags = vec![
        if window.get("on_screen").and_then(Value::as_bool) == Some(true) {
            "on-screen"
        } else {
            "offscreen"
        },
    ];
    if window.get("minimized").and_then(Value::as_bool) == Some(true) {
        flags.push("minimized");
    }
    if front_pid.is_some() && number("pid") == front_pid {
        flags.push("front");
    }
    format!("{label}  {identity}  {geometry}  {}", flags.join(", "))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use serde_json::json;

    use super::*;
    use crate::cli_cmd::{parse_cli, render_outcome, routes_locally};

    fn write_vm_files(root: &Path, vm: &str, port: Option<u16>, token: Option<&str>) {
        let directory = root.join("vms").join(vm);
        std::fs::create_dir_all(&directory).expect("vm folder");
        if let Some(port) = port {
            std::fs::write(directory.join("bridge.port"), port.to_string()).expect("bridge.port");
        }
        if let Some(token) = token {
            std::fs::write(directory.join("bridge.token"), token).expect("bridge.token");
        }
    }

    /// Loopback HTTP server answering exactly one request; returns the
    /// bound port and a handle yielding the request text it saw.
    fn serve_once(
        status: &'static str,
        content_type: &'static str,
        body: Vec<u8>,
    ) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("loopback address").port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).expect("read request");
                assert!(read > 0, "client closed before sending its request");
                request.extend_from_slice(&chunk[..read]);
            }
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
            String::from_utf8_lossy(&request).into_owned()
        });
        (port, handle)
    }

    fn sample_snapshot() -> Value {
        json!({
            "v": 2,
            "inst": "3fa9c2d1",
            "seq": 42,
            "t": 1_767_225_600_123_u64,
            "disp": [1512, 982],
            "scale": 2.0,
            "front_pid": 412,
            "sr": false,
            "menubar": { "h": 37, "x0": 0, "x1": 1512 },
            "windows": [
                {
                    "id": 1042, "pid": 412, "layer": 0, "z": 0,
                    "bundle": "com.apple.Safari", "app": "Safari", "title": "Apple",
                    "x": 120, "y": 90, "w": 1180, "h": 760,
                    "on_screen": true, "minimized": false
                },
                {
                    "id": 1043, "pid": 501, "layer": 0, "z": 1,
                    "bundle": "", "app": "Notes",
                    "x": 10, "y": 20, "w": 400, "h": 300,
                    "on_screen": false, "minimized": true
                }
            ],
            "stale": false,
            "age_ms": 120,
            "revision": 57
        })
    }

    #[test]
    fn windows_list_reads_the_bridge_feed_and_renders_human_and_json() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let body = serde_json::to_vec(&sample_snapshot()).expect("snapshot json");
        let (port, server) = serve_once("200 OK", "application/json", body);
        write_vm_files(root, "work", Some(port), Some("tok-123\n"));

        let flags = Flags {
            vm: Some(String::from("work")),
            ..Flags::default()
        };
        let outcome = windows_list_outcome(root, &flags);
        let request = server.join().expect("server thread");
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert!(
            request.starts_with("GET /windows HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer tok-123\r\n"),
            "auth header missing: {request}"
        );

        // The structured payload is the bridge snapshot verbatim plus vm.
        let data = outcome.data.as_object().expect("object payload");
        for (key, value) in sample_snapshot().as_object().expect("sample object") {
            assert_eq!(&data[key], value, "field {key} must be verbatim");
        }
        assert_eq!(data["vm"], "work");
        assert_eq!(
            data.len(),
            sample_snapshot().as_object().expect("sample").len() + 1
        );

        // Human rendering: header, app/title, bundle or pid, geometry, flags.
        assert_eq!(
            outcome.human.lines().next(),
            Some("Windows in VM work: 2"),
            "{}",
            outcome.human
        );
        let lines: Vec<&str> = outcome.human.lines().collect();
        assert!(lines[1].contains("Safari — Apple"), "{}", lines[1]);
        assert!(lines[1].contains("com.apple.Safari"), "{}", lines[1]);
        assert!(lines[1].contains("1180x760+120+90"), "{}", lines[1]);
        assert!(lines[1].contains("on-screen"), "{}", lines[1]);
        assert!(lines[1].contains("front"), "{}", lines[1]);
        assert!(!lines[1].contains("minimized"), "{}", lines[1]);
        assert!(lines[2].contains("Notes"), "{}", lines[2]);
        assert!(lines[2].contains("pid 501"), "{}", lines[2]);
        assert!(lines[2].contains("400x300+10+20"), "{}", lines[2]);
        assert!(lines[2].contains("offscreen"), "{}", lines[2]);
        assert!(lines[2].contains("minimized"), "{}", lines[2]);
        assert!(!lines[2].contains("front"), "{}", lines[2]);
        assert!(
            !outcome.human.contains("stale"),
            "fresh snapshot has no warning: {}",
            outcome.human
        );

        // --json prints the structured payload verbatim.
        let json_flags = Flags {
            json: true,
            ..flags
        };
        let rendered = render_outcome(&json_flags, &outcome.data, Some(&outcome.human))
            .expect("json rendering");
        let parsed: Value = serde_json::from_str(&rendered).expect("pretty json");
        assert_eq!(parsed, outcome.data);
    }

    #[test]
    fn windows_list_marks_a_stale_snapshot_and_accepts_an_empty_list() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let snapshot = json!({
            "v": 2,
            "seq": 0,
            "disp": [1512, 982],
            "scale": 1.0,
            "front_pid": null,
            "windows": [],
            "stale": true,
            "age_ms": 4500,
            "revision": 0
        });
        let body = serde_json::to_vec(&snapshot).expect("snapshot json");
        let (port, server) = serve_once("200 OK", "application/json", body);
        write_vm_files(root, "work", Some(port), Some("tok"));
        let flags = Flags {
            vm: Some(String::from("work")),
            ..Flags::default()
        };
        let outcome = windows_list_outcome(root, &flags);
        let _ = server.join().expect("server thread");
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["windows"], json!([]));
        assert_eq!(outcome.data["stale"], true);
        assert_eq!(outcome.data["age_ms"], 4500);
        assert!(
            outcome.human.starts_with("Windows in VM work: 0\n"),
            "{}",
            outcome.human
        );
        assert!(outcome.human.contains("stale"), "{}", outcome.human);
        assert!(outcome.human.contains("4500"), "{}", outcome.human);
    }

    #[test]
    fn windows_list_fails_when_the_bridge_port_or_token_is_missing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let flags = Flags {
            vm: Some(String::from("work")),
            ..Flags::default()
        };

        // No VM folder at all: missing port file.
        let outcome = windows_list_outcome(root, &flags);
        assert_eq!(outcome.code, 1);
        let error = outcome.data["error"].as_str().expect("error field");
        assert!(
            error.contains("guest bridge is not running for VM work; start the VM first"),
            "{error}"
        );
        assert_eq!(outcome.human, error);

        // Port present, token missing.
        write_vm_files(root, "work", Some(8080), None);
        let outcome = windows_list_outcome(root, &flags);
        assert_eq!(outcome.code, 1);
        let error = outcome.data["error"].as_str().expect("error field");
        assert!(
            error.contains("guest bridge is not running for VM work; start the VM first"),
            "{error}"
        );

        // Port and token present but nothing listens there.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let dead_port = listener.local_addr().expect("address").port();
        drop(listener);
        write_vm_files(root, "work", Some(dead_port), Some("tok"));
        let outcome = windows_list_outcome(root, &flags);
        assert_eq!(outcome.code, 1);
        let error = outcome.data["error"].as_str().expect("error field");
        assert!(
            error.contains("guest bridge is not running for VM work; start the VM first"),
            "{error}"
        );
    }

    #[test]
    fn windows_list_maps_http_statuses_and_bad_bodies_to_clear_failures() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let flags = Flags {
            vm: Some(String::from("work")),
            ..Flags::default()
        };

        for (status, expected) in [
            ("401 Unauthorized", "rejected the token"),
            ("404 Not Found", "no window snapshot"),
            ("503 Service Unavailable", "feed is disabled"),
        ] {
            let (port, server) = serve_once(status, "text/plain", b"nope".to_vec());
            write_vm_files(root, "work", Some(port), Some("tok"));
            let outcome = windows_list_outcome(root, &flags);
            let _ = server.join().expect("server thread");
            assert_eq!(outcome.code, 1, "{status}");
            let error = outcome.data["error"].as_str().expect("error field");
            assert!(error.contains(expected), "{status}: {error}");
            assert_eq!(outcome.human, error);
        }

        for (label, body, expected) in [
            ("malformed", b"not json".to_vec(), "not valid JSON"),
            ("non-utf8", vec![0xff_u8, 0xfe, b'{'], "not valid UTF-8"),
            ("non-object", b"[1,2,3]".to_vec(), "not a JSON object"),
            ("no windows", b"{\"seq\":1}".to_vec(), "has no windows list"),
        ] {
            let (port, server) = serve_once("200 OK", "application/json", body);
            write_vm_files(root, "work", Some(port), Some("tok"));
            let outcome = windows_list_outcome(root, &flags);
            let _ = server.join().expect("server thread");
            assert_eq!(outcome.code, 1, "{label}");
            let error = outcome.data["error"].as_str().expect("error field");
            assert!(error.contains(expected), "{label}: {error}");
        }

        // Oversized response: one byte past the cap fails cleanly.
        let oversized = vec![b' '; usize::try_from(MAX_WINDOWS_RESPONSE_BYTES).expect("cap") + 1];
        let (port, server) = serve_once("200 OK", "application/json", oversized);
        write_vm_files(root, "work", Some(port), Some("tok"));
        let outcome = windows_list_outcome(root, &flags);
        let _ = server.join().expect("server thread");
        assert_eq!(outcome.code, 1);
        let error = outcome.data["error"].as_str().expect("error field");
        assert!(error.contains("too large"), "{error}");
    }

    #[test]
    fn windows_list_is_a_local_two_word_command_listed_in_help() {
        let words: Vec<String> = ["windows", "list", "--json", "--vm", "work"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect();
        let (_, path, args, flags) = parse_cli(&words);
        assert_eq!(path, ["windows", "list"]);
        assert!(args.is_empty());
        assert!(flags.json);
        assert_eq!(flags.vm.as_deref(), Some("work"));
        assert!(
            routes_locally(&path, &args),
            "windows list must be local-only"
        );
        assert!(super::super::is_local_only(&path));

        let help = super::super::HELP;
        assert!(help.contains("windows list"), "HELP must list windows list");

        // The dispatcher routes to the local handler (and fails on the
        // missing bridge rather than reporting an unknown command).
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = super::super::execute(
            directory.path(),
            &path,
            &args,
            &Flags {
                vm: Some(String::from("work")),
                ..Flags::default()
            },
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert!(
            outcome
                .human
                .contains("guest bridge is not running for VM work"),
            "{}",
            outcome.human
        );
    }
}
