//! End-to-end stdio check: spawn the built launcher with `--mcp` and
//! drive one real JSON-RPC session over its pipes (NDJSON in/out,
//! `initialize` -> `tools/list` -> `tools/call` -> parse error -> EOF).
//!
//! This is the subprocess twin of the in-process `serve` tests in
//! `src/mcp/tests.rs`: it proves the shipped binary speaks the
//! protocol byte-for-byte — every stdout line is one valid JSON-RPC
//! message and nothing else (audit goes to stderr, discarded here).

#![allow(
    clippy::expect_used,
    reason = "e2e fixture failures must fail loudly with context"
)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use serde_json::{Value, json};

/// Per-response budget: the local tools answer in milliseconds; this
/// only bounds a hung server so CI fails instead of stalling.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);

/// A spawned `--mcp` server with a line-reader thread feeding a
/// channel, so every read is timeout-bounded.
struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl McpClient {
    fn spawn(root: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_reims-studio"))
            .args(["--mcp", "--portable"])
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Audit lines are stderr by design; the byte volume is
            // tiny, and this test asserts on stdout only.
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn reims-studio --mcp");
        let stdout: ChildStdout = child.stdout.take().expect("stdout piped");
        let stdin = child.stdin.take().expect("stdin piped");
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if sender.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines: receiver,
        }
    }

    /// Writes one raw line to the server's stdin.
    fn send_raw(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(line.as_bytes()).expect("write request");
        stdin.write_all(b"\n").expect("write newline");
        stdin.flush().expect("flush request");
    }

    /// Reads the next stdout line and parses it as JSON: a line that
    /// is not valid JSON fails the test here, which is exactly the
    /// stdout-purity contract.
    fn recv_json(&mut self) -> Value {
        match self.lines.recv_timeout(RESPONSE_TIMEOUT) {
            Ok(line) => serde_json::from_str(&line)
                .unwrap_or_else(|error| panic!("stdout line is not JSON ({error}): {line}")),
            Err(RecvTimeoutError::Timeout) => panic!("no MCP response within {RESPONSE_TIMEOUT:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("MCP stdout closed before a response"),
        }
    }

    /// Sends one JSON-RPC request and returns its response, asserting
    /// the echoed `id` and the absence of a top-level `error`.
    fn request(&mut self, id: Value, method: &str, params: Value) -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send_raw(&line.to_string());
        let response = self.recv_json();
        assert_eq!(response["jsonrpc"], "2.0", "response: {response}");
        assert_eq!(response["id"], id, "response: {response}");
        assert!(response.get("error").is_none(), "response: {response}");
        response["result"].clone()
    }

    /// Sends one `tools/call` request and returns the tool result.
    fn call_tool(&mut self, id: Value, name: &str, arguments: Value) -> Value {
        self.request(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    /// Closes stdin (EOF), asserts the process exits 0, and asserts
    /// no further stdout line was buffered after the last response.
    fn finish(mut self) {
        drop(self.stdin.take());
        let status = self.child.wait().expect("wait for MCP exit");
        assert!(status.success(), "MCP server exit status: {status}");
        match self.lines.recv_timeout(RESPONSE_TIMEOUT) {
            Err(RecvTimeoutError::Disconnected) => {}
            Ok(extra) => panic!("unexpected extra stdout line after last response: {extra}"),
            Err(RecvTimeoutError::Timeout) => {
                panic!("MCP stdout stayed open after process exit")
            }
        }
    }
}

#[test]
fn mcp_stdio_session_initialize_list_call_parse_error_and_eof() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    // The minimal portable-root shape the local `vm list`/`vm status`
    // commands read; an empty `vms/` inventory is the expected state.
    std::fs::write(
        root.join("settings.toml"),
        "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
    )
    .expect("settings.toml");

    let mut client = McpClient::spawn(root);

    // initialize: protocol negotiated, server identified.
    let result = client.request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "mcp-stdio-e2e", "version": "0" },
        }),
    );
    assert_eq!(result["protocolVersion"], "2025-06-18", "{result}");
    assert_eq!(result["serverInfo"]["name"], "reims-studio", "{result}");

    // The initialized notification draws no reply (the next line read
    // must be the tools/list response, proving it stayed silent).
    client.send_raw(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);

    // tools/list: the full tool surface, key names present.
    let result = client.request(json!(2), "tools/list", json!({}));
    let tools = result["tools"].as_array().expect("tools array");
    assert!(
        tools.len() >= 24,
        "expected at least 24 tools, got {}: {tools:?}",
        tools.len()
    );
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for key in [
        "screenshot",
        "key",
        "type",
        "click",
        "type_secret",
        "vm_status",
        "list_vms",
        "vm_start",
        "vm_stop",
        "job_status",
        "snapshot_list",
        "qmp",
        "session_clone",
        "session_delete",
    ] {
        assert!(names.contains(&key), "tool {key} missing from {names:?}");
    }

    // tools/call list_vms on the empty root: count 0 through the real
    // inventory scan.
    let result = client.call_tool(json!(3), "list_vms", json!({}));
    assert_eq!(
        result["structuredContent"]["count"], 0,
        "list_vms result: {result}"
    );

    // tools/call vm_status for the (absent) default VM: stopped.
    let result = client.call_tool(json!(4), "vm_status", json!({}));
    assert_eq!(
        result["structuredContent"]["launched"], false,
        "vm_status result: {result}"
    );
    let text = result["content"][0]["text"]
        .as_str()
        .expect("vm_status text content");
    assert!(text.contains("stopped"), "vm_status text: {text}");

    // A broken line draws a -32700 parse error with id null, and the
    // session stays usable afterwards.
    client.send_raw("this is not json");
    let response = client.recv_json();
    assert_eq!(response["id"], Value::Null, "{response}");
    assert_eq!(response["error"]["code"], -32700, "{response}");

    let _ = client.request(json!(5), "ping", json!({}));

    // EOF: clean exit 0 and no trailing stdout bytes.
    client.finish();
}
