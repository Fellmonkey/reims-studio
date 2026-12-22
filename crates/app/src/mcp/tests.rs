use super::{
    Executor, JobSnapshot, Region, SESSION_MARKER_FILE, ScreenshotFormat, ServerState,
    SessionMarker, SessionMarkerCheck, audit_secret_line, check_session_marker, clamp_region,
    handle_line, map_region_to_source, parse_mcp_root, process_screenshot, scale_coord,
    secret_env_name, serve, session_marker_path, write_session_marker,
};
use crate::cli_cmd::{CmdOutcome, Flags};
use reims_core::prelude::KeymapConfig;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::io::Cursor;
use std::path::PathBuf;

/// One recorded executor call.
#[derive(Debug, Clone)]
struct RecordedCall {
    path: Vec<String>,
    args: Vec<String>,
    flags: Flags,
}

/// Scripted executor: records every `execute` and returns the fixed
/// outcome; captures return the fixed canned PNG. Jobs complete
/// synchronously (recorded through `execute`, immediately done) —
/// the gated fake below covers the genuinely-running transition.
struct FakeExecutor {
    calls: RefCell<Vec<RecordedCall>>,
    outcome: CmdOutcome,
    capture: Result<Vec<u8>, String>,
    capture_calls: RefCell<Vec<String>>,
    jobs: RefCell<std::collections::HashMap<String, JobSnapshot>>,
    job_seq: RefCell<u64>,
    secrets: RefCell<std::collections::HashMap<String, String>>,
    /// Portable root reported to the session tools; the session
    /// tests point it at a temp dir.
    root: PathBuf,
    /// Emulate the real clone/delete filesystem effects under
    /// `root`: a successful `vm clone` creates the clone folder
    /// (as `clone_vm_sync` does) and a successful `vm delete`
    /// removes the target folder whole (as `vm delete` without
    /// `--keep-files` does), so the marker lifecycle is testable
    /// end to end through the tool layer.
    emulate_vm_folders: bool,
}

impl FakeExecutor {
    fn ok(data: Value, human: &str) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            outcome: CmdOutcome {
                code: 0,
                data,
                human: human.to_owned(),
            },
            capture: Ok(tiny_png()),
            capture_calls: RefCell::new(Vec::new()),
            jobs: RefCell::new(std::collections::HashMap::new()),
            job_seq: RefCell::new(0),
            secrets: RefCell::new(std::collections::HashMap::new()),
            root: PathBuf::new(),
            emulate_vm_folders: false,
        }
    }

    fn with_secret(&self, setting: &str, secret: &str) {
        self.secrets
            .borrow_mut()
            .insert(setting.to_owned(), secret.to_owned());
    }

    fn with_outcome(outcome: CmdOutcome) -> Self {
        let mut fake = Self::ok(json!({}), "ok");
        fake.outcome = outcome;
        fake
    }
}

impl Executor for FakeExecutor {
    fn execute(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> CmdOutcome {
        self.calls.borrow_mut().push(RecordedCall {
            path: path.iter().map(|part| (*part).to_owned()).collect(),
            args: args.clone(),
            flags: flags.clone(),
        });
        let outcome = self.outcome.clone();
        if self.emulate_vm_folders {
            if path == ["vm", "clone"] && outcome.code == 0 {
                // The real clone creates vms/<name>/ (the name is
                // the positional arg, or the outcome's `name`
                // when the CLI picked the default).
                let clone_name = args.first().cloned().or_else(|| {
                    outcome
                        .data
                        .get("name")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                });
                if let Some(name) = clone_name {
                    let dir = self.root.join("vms").join(&name);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::fs::write(dir.join("disk.qcow2"), b"overlay");
                }
            } else if path == ["vm", "delete"] && outcome.code == 0 {
                // The real delete (no --keep-files) removes the
                // whole vms/<name>/ folder, marker included.
                if let Some(vm) = &flags.vm {
                    let _ = std::fs::remove_dir_all(self.root.join("vms").join(vm));
                }
            }
        }
        outcome
    }

    fn capture_png(&self, vm: &str) -> Result<Vec<u8>, String> {
        self.capture_calls.borrow_mut().push(vm.to_owned());
        self.capture.clone()
    }

    fn start_job(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> Result<String, String> {
        let outcome = self.execute(path, args, flags);
        let mut seq = self.job_seq.borrow_mut();
        *seq += 1;
        let job_id = format!("job-fake-{seq}");
        let status = if outcome.code == 0 { "done" } else { "failed" };
        self.jobs.borrow_mut().insert(
            job_id.clone(),
            JobSnapshot {
                status: status.to_owned(),
                outcome: Some(outcome),
            },
        );
        Ok(job_id)
    }

    fn job_status(&self, job_id: &str) -> Result<JobSnapshot, String> {
        self.jobs
            .borrow()
            .get(job_id)
            .cloned()
            .ok_or_else(|| format!("unknown job: {job_id}"))
    }

    fn secret(&self, setting: &str) -> Option<String> {
        self.secrets.borrow().get(setting).cloned()
    }

    fn portable_root(&self) -> &std::path::Path {
        &self.root
    }
}

/// Executor whose jobs block on a gate the test releases, so the
/// running → done transition is observable through `job_status`.
struct GatedExecutor {
    jobs: std::sync::Arc<super::JobRegistry>,
    gate: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    outcome: CmdOutcome,
    root: PathBuf,
}

impl Executor for GatedExecutor {
    fn execute(&self, _path: &[&str], _args: Vec<String>, _flags: &Flags) -> CmdOutcome {
        self.outcome.clone()
    }

    fn capture_png(&self, _vm: &str) -> Result<Vec<u8>, String> {
        Err(String::from("gated fake cannot capture"))
    }

    fn start_job(
        &self,
        _path: &[&str],
        _args: Vec<String>,
        _flags: &Flags,
    ) -> Result<String, String> {
        let gate = std::sync::Arc::clone(&self.gate);
        let outcome = self.outcome.clone();
        self.jobs.start(move || {
            let (lock, cvar) = &*gate;
            let mut released = lock.lock().expect("gate lock");
            while !*released {
                released = cvar.wait(released).expect("gate wait");
            }
            outcome
        })
    }

    fn job_status(&self, job_id: &str) -> Result<JobSnapshot, String> {
        self.jobs.status(job_id)
    }

    fn portable_root(&self) -> &std::path::Path {
        &self.root
    }
}

impl GatedExecutor {
    fn new(outcome: CmdOutcome) -> Self {
        Self {
            jobs: std::sync::Arc::new(super::JobRegistry::default()),
            gate: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            outcome,
            root: PathBuf::new(),
        }
    }

    fn release_gate(&self) {
        let (lock, cvar) = &*self.gate;
        *lock.lock().expect("gate lock") = true;
        cvar.notify_all();
    }
}

/// A real 2x1 PNG, encoded with the same `image` crate the
/// production downscale uses.
fn tiny_png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .expect("tiny png encodes");
    cursor.into_inner()
}

fn request_line(id: Value, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

fn initialize_line(version: &str) -> String {
    request_line(
        json!(1),
        "initialize",
        json!({ "protocolVersion": version, "capabilities": {} }),
    )
}

/// A state that has completed `initialize` against `exec`.
fn initialized_state(exec: &dyn Executor) -> ServerState {
    let mut state = ServerState::default();
    let response =
        handle_line(&initialize_line("2025-06-18"), &mut state, exec).expect("initialize answers");
    assert!(response.get("result").is_some(), "{response}");
    state
}

/// Full JSON-RPC response for one `tools/call` on a fresh
/// initialized state.
fn call_tool(exec: &dyn Executor, name: &str, arguments: Value) -> Value {
    let mut state = initialized_state(exec);
    let line = request_line(
        json!(2),
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    );
    handle_line(&line, &mut state, exec).expect("tools/call answers")
}

fn call_result(exec: &dyn Executor, name: &str, arguments: Value) -> Value {
    let response = call_tool(exec, name, arguments);
    response
        .get("result")
        .cloned()
        .unwrap_or_else(|| panic!("expected a tool result, got {response}"))
}

#[test]
fn negotiation_echoes_each_supported_version_and_falls_back_to_newest() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    for version in ["2025-06-18", "2025-03-26", "2024-11-05"] {
        let mut state = ServerState::default();
        let response =
            handle_line(&initialize_line(version), &mut state, &fake).expect("initialize answers");
        assert_eq!(response["result"]["protocolVersion"], version, "{response}");
        assert_eq!(response["result"]["serverInfo"]["name"], "reims-studio");
        assert_eq!(
            response["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(
            response["result"]["capabilities"]["tools"].is_object(),
            "{response}"
        );
        assert!(state.initialized);
    }
    // An unsupported request still gets the newest supported version.
    let mut state = ServerState::default();
    let response =
        handle_line(&initialize_line("1999-01-01"), &mut state, &fake).expect("initialize answers");
    assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn tools_before_initialize_are_refused_with_minus_32002() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut state = ServerState::default();
    for line in [
        request_line(json!(1), "tools/list", json!({})),
        request_line(
            json!(1),
            "tools/call",
            json!({ "name": "list_vms", "arguments": {} }),
        ),
    ] {
        let response = handle_line(&line, &mut state, &fake).expect("answers with an error");
        assert_eq!(response["error"]["code"], -32002, "{response}");
    }
    assert!(fake.calls.borrow().is_empty(), "nothing dispatched");
}

#[test]
fn unknown_method_is_minus_32601_and_unknown_tool_is_minus_32602() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut state = initialized_state(&fake);
    let response = handle_line(
        &request_line(json!(3), "bogus/method", json!({})),
        &mut state,
        &fake,
    )
    .expect("answers");
    assert_eq!(response["error"]["code"], -32601, "{response}");

    let response = call_tool(&fake, "bogus_tool", json!({}));
    assert_eq!(response["error"]["code"], -32602, "{response}");
}

#[test]
fn broken_json_is_minus_32700_with_null_id() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut state = ServerState::default();
    let response = handle_line("{not json", &mut state, &fake).expect("answers");
    assert_eq!(response["error"]["code"], -32700, "{response}");
    assert_eq!(response["id"], Value::Null);
}

#[test]
fn invalid_requests_are_minus_32600() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut state = ServerState::default();
    // Not an object at all.
    let response = handle_line("42", &mut state, &fake).expect("answers");
    assert_eq!(response["error"]["code"], -32600, "{response}");
    assert_eq!(response["id"], Value::Null);
    // Wrong jsonrpc version, id echoed back.
    let line = json!({ "jsonrpc": "1.0", "id": 5, "method": "ping" }).to_string();
    let response = handle_line(&line, &mut state, &fake).expect("answers");
    assert_eq!(response["error"]["code"], -32600, "{response}");
    assert_eq!(response["id"], 5);
    // Missing method.
    let line = json!({ "jsonrpc": "2.0", "id": 6 }).to_string();
    let response = handle_line(&line, &mut state, &fake).expect("answers");
    assert_eq!(response["error"]["code"], -32600, "{response}");
}

#[test]
fn notifications_never_answer() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut state = ServerState::default();
    for line in [
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {} }).to_string(),
        json!({ "jsonrpc": "2.0", "method": "ping" }).to_string(),
    ] {
        assert!(
            handle_line(&line, &mut state, &fake).is_none(),
            "{line} must not answer"
        );
    }
    // The initialized notification flips the gate even without a
    // preceding initialize request (lenient lifecycle).
    assert!(state.initialized);
}

#[test]
fn batch_lines_are_processed_element_by_element() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut state = ServerState::default();
    let batch = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } },
        { "jsonrpc": "2.0", "method": "notifications/initialized" },
        { "jsonrpc": "2.0", "id": 2, "method": "ping" },
    ])
    .to_string();
    let response = handle_line(&batch, &mut state, &fake).expect("batch answers");
    let items = response.as_array().expect("batch reply is an array");
    assert_eq!(items.len(), 2, "the notification produced no reply");
    assert_eq!(items[0]["id"], 1);
    assert_eq!(items[1]["id"], 2);
}

#[test]
fn tools_list_advertises_the_console_lifecycle_snapshot_and_qmp_tools() {
    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut state = initialized_state(&fake);
    let response = handle_line(
        &request_line(json!(1), "tools/list", json!({})),
        &mut state,
        &fake,
    )
    .expect("answers");
    let names: Vec<&str> = response["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(
        names,
        [
            "screenshot",
            "key",
            "type",
            "click",
            "mouse",
            "drag",
            "key_down",
            "key_up",
            "button_down",
            "button_up",
            "release",
            "type_secret",
            "vm_status",
            "list_vms",
            "vm_start",
            "vm_stop",
            "vm_restart",
            "vm_suspend",
            "vm_resume",
            "job_status",
            "snapshot_list",
            "snapshot_create",
            "snapshot_restore",
            "snapshot_delete",
            "qmp",
            "session_clone",
            "session_delete"
        ]
    );
    // The screenshot format enum and the qmp execute requirement
    // are advertised in the schemas clients validate against.
    let tools = response["result"]["tools"].as_array().expect("tools array");
    let by_name = |name: &str| {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .expect("tool present")
    };
    assert_eq!(
        by_name("screenshot")["inputSchema"]["properties"]["format"]["enum"],
        json!(["png", "jpeg"])
    );
    assert_eq!(
        by_name("qmp")["inputSchema"]["properties"]["command"]["required"],
        json!(["execute"])
    );
    assert_eq!(
        by_name("snapshot_restore")["inputSchema"]["required"],
        json!(["name", "confirm"])
    );
    // The session tools: clone's name is optional, delete's vm is
    // required (a destructive delete names its target explicitly).
    assert_eq!(
        by_name("session_clone")["inputSchema"]["required"],
        json!([])
    );
    assert_eq!(
        by_name("session_delete")["inputSchema"]["required"],
        json!(["vm"])
    );
}

#[test]
fn every_tool_reaches_the_executor_with_the_right_path_args_and_flags() {
    // key with an explicit mac keymap preset.
    let fake = FakeExecutor::ok(json!({ "keys_sent": 1 }), "Sent 1 key chord(s).");
    let result = call_result(&fake, "key", json!({ "chord": "esc", "keymap": "mac" }));
    assert_eq!(result["isError"], false);
    assert_eq!(result["content"][0]["text"], "Sent 1 key chord(s).");
    assert_eq!(result["structuredContent"]["keys_sent"], 1);
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].path, ["key"]);
        assert_eq!(calls[0].args, ["esc"]);
        assert_eq!(
            calls[0].flags.options.keymap(),
            Some(&KeymapConfig::macos())
        );
        assert_eq!(calls[0].flags.vm, None);
    }

    // type passes the text as one argument, untouched.
    let fake = FakeExecutor::ok(json!({ "chars_sent": 11 }), "Typed 11 character(s).");
    call_result(&fake, "type", json!({ "text": "hello world" }));
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["type"]);
        assert_eq!(calls[0].args, ["hello world"]);
    }

    // click without references passes tablet units through.
    let fake = FakeExecutor::ok(json!({ "clicked": true }), "clicked");
    call_result(&fake, "click", json!({ "x": 100, "y": 200 }));
    assert_eq!(fake.calls.borrow()[0].path, ["click"]);
    assert_eq!(fake.calls.borrow()[0].args, ["100", "200"]);

    // click with references scales into tablet units (clamped).
    let fake = FakeExecutor::ok(json!({ "clicked": true }), "clicked");
    call_result(
        &fake,
        "click",
        json!({ "x": 960, "y": 540, "ref_width": 1920, "ref_height": 1080 }),
    );
    assert_eq!(fake.calls.borrow()[0].args, ["16383", "16383"]);

    // mouse is the move-only variant.
    let fake = FakeExecutor::ok(json!({ "clicked": false }), "moved");
    call_result(&fake, "mouse", json!({ "x": 1, "y": 2 }));
    assert_eq!(fake.calls.borrow()[0].path, ["mouse"]);
    assert_eq!(fake.calls.borrow()[0].args, ["1", "2"]);

    // drag scales both endpoints against the same references.
    let fake = FakeExecutor::ok(json!({}), "dragged");
    call_result(
        &fake,
        "drag",
        json!({ "x1": 0, "y1": 0, "x2": 1920, "y2": 1080, "ref_width": 1920, "ref_height": 1080 }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["drag"]);
    assert_eq!(fake.calls.borrow()[0].args, ["0", "0", "32767", "32767"]);

    // vm_status defaults to no --vm flag...
    let fake = FakeExecutor::ok(json!({ "launched": false }), "stopped");
    call_result(&fake, "vm_status", json!({}));
    assert_eq!(fake.calls.borrow()[0].path, ["vm", "status"]);
    assert_eq!(fake.calls.borrow()[0].flags.vm, None);

    // ...and carries a named VM through to the flags.
    let fake = FakeExecutor::ok(json!({ "name": "other-vm" }), "stopped");
    call_result(&fake, "vm_status", json!({ "vm": "other-vm" }));
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // list_vms is the local `vm list` inventory command.
    let fake = FakeExecutor::ok(json!({ "count": 0 }), "0 VM(s)");
    call_result(&fake, "list_vms", json!({}));
    assert_eq!(fake.calls.borrow()[0].path, ["vm", "list"]);
    assert!(fake.calls.borrow()[0].args.is_empty());

    // vm_start stays synchronous even with wait:false.
    let fake = FakeExecutor::ok(json!({ "started": true }), "VM started.");
    call_result(
        &fake,
        "vm_start",
        json!({ "vm": "other-vm", "wait": false }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["vm", "start"]);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // vm_stop carries --force through.
    let fake = FakeExecutor::ok(json!({ "stopped": true }), "VM stopped.");
    call_result(&fake, "vm_stop", json!({ "vm": "other-vm", "force": true }));
    assert_eq!(fake.calls.borrow()[0].path, ["vm", "stop"]);
    assert!(fake.calls.borrow()[0].flags.force);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // The async lifecycle tools go through start_job (the sync fake
    // records them as ordinary execute calls with a done job).
    for (tool, path) in [
        ("vm_restart", ["vm", "restart"]),
        ("vm_suspend", ["vm", "suspend"]),
        ("vm_resume", ["vm", "resume"]),
    ] {
        let fake = FakeExecutor::ok(json!({}), "done");
        let result = call_result(&fake, tool, json!({ "vm": "other-vm" }));
        assert_eq!(result["structuredContent"]["status"], "running", "{tool}");
        assert!(
            result["structuredContent"]["job_id"]
                .as_str()
                .expect("job id")
                .starts_with("job-"),
            "{tool}: {result}"
        );
        assert_eq!(fake.calls.borrow()[0].path, path, "{tool}");
        assert_eq!(
            fake.calls.borrow()[0].flags.vm.as_deref(),
            Some("other-vm"),
            "{tool}"
        );
    }

    // snapshot tools map onto the snapshot commands; restore and
    // delete set --yes only behind confirm:true.
    let fake = FakeExecutor::ok(json!({}), "list");
    call_result(&fake, "snapshot_list", json!({ "vm": "other-vm" }));
    assert_eq!(fake.calls.borrow()[0].path, ["snapshot", "list"]);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));
    assert!(!fake.calls.borrow()[0].flags.yes);

    let fake = FakeExecutor::ok(json!({}), "created");
    call_result(
        &fake,
        "snapshot_create",
        json!({ "vm": "other-vm", "name": "before-update" }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["snapshot", "create"]);
    assert_eq!(fake.calls.borrow()[0].args, ["before-update"]);
    assert!(!fake.calls.borrow()[0].flags.yes);

    for (tool, verb) in [
        ("snapshot_restore", "restore"),
        ("snapshot_delete", "delete"),
    ] {
        let fake = FakeExecutor::ok(json!({}), "ok");
        call_result(
            &fake,
            tool,
            json!({ "vm": "other-vm", "name": "snap-1", "confirm": true }),
        );
        assert_eq!(fake.calls.borrow()[0].path, ["snapshot", verb], "{tool}");
        assert_eq!(fake.calls.borrow()[0].args, ["snap-1"], "{tool}");
        assert!(fake.calls.borrow()[0].flags.yes, "{tool} must set --yes");
        assert_eq!(
            fake.calls.borrow()[0].flags.vm.as_deref(),
            Some("other-vm"),
            "{tool}"
        );
    }

    // qmp passes the command object verbatim as one JSON argument.
    let fake = FakeExecutor::ok(json!({ "status": "running" }), "reply");
    call_result(
        &fake,
        "qmp",
        json!({
            "command": { "execute": "query-status", "arguments": { "x": 1 } },
            "vm": "other-vm",
        }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["qmp"]);
    let sent: Value =
        serde_json::from_str(&fake.calls.borrow()[0].args[0]).expect("qmp arg is JSON");
    assert_eq!(sent["execute"], "query-status");
    assert_eq!(sent["arguments"]["x"], 1);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));
}

#[test]
fn screenshot_returns_an_image_content_block_with_png_bytes() {
    let fake = FakeExecutor::ok(json!({}), "unused");
    let result = call_result(&fake, "screenshot", json!({}));
    assert_eq!(
        fake.capture_calls.borrow().clone(),
        vec![reims_engine_mgr::DEFAULT_VM.to_owned()]
    );
    assert_eq!(result["isError"], false);
    assert_eq!(result["content"][0]["type"], "image");
    assert_eq!(result["content"][0]["mimeType"], "image/png");
    // base64 of a PNG: the "iVBOR" prefix is the PNG signature.
    let data = result["content"][0]["data"].as_str().expect("image data");
    assert!(data.starts_with("iVBOR"), "PNG base64 header: {data}");
    assert_eq!(result["content"][1]["text"], "2x1 (source 2x1)");
    assert_eq!(result["structuredContent"]["width"], 2);
    assert_eq!(result["structuredContent"]["height"], 1);
    assert_eq!(result["structuredContent"]["source_width"], 2);
    assert_eq!(result["structuredContent"]["source_height"], 1);
    assert_eq!(
        result["structuredContent"]["vm"],
        reims_engine_mgr::DEFAULT_VM
    );
    assert_eq!(result["structuredContent"]["format"], "png");
    assert_eq!(result["structuredContent"]["region"], Value::Null);

    // A non-default VM now captures too (per-VM parity), and an
    // explicit region/format flow through the tool layer: the
    // fake's 2x1 frame cropped to the left pixel, encoded JPEG.
    let fake = FakeExecutor::ok(json!({}), "unused");
    let result = call_result(
        &fake,
        "screenshot",
        json!({
            "vm": "other-vm",
            "format": "jpeg",
            "region": { "x": 0, "y": 0, "width": 1, "height": 1 },
        }),
    );
    assert_eq!(fake.capture_calls.borrow().clone(), vec!["other-vm"]);
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["content"][0]["mimeType"], "image/jpeg");
    let data = result["content"][0]["data"].as_str().expect("image data");
    assert!(data.starts_with("/9j/"), "JPEG base64 header: {data}");
    assert_eq!(result["structuredContent"]["format"], "jpeg");
    assert_eq!(result["structuredContent"]["vm"], "other-vm");
    assert_eq!(result["structuredContent"]["width"], 1);
    assert_eq!(result["structuredContent"]["height"], 1);
    assert_eq!(result["structuredContent"]["source_width"], 2);
    assert_eq!(
        result["structuredContent"]["region"],
        json!({ "x": 0, "y": 0, "width": 1, "height": 1 })
    );
}

#[test]
fn screenshot_capture_failure_is_an_is_error_result() {
    let mut fake = FakeExecutor::ok(json!({}), "unused");
    fake.capture = Err(String::from("VM is not running"));
    let result = call_result(&fake, "screenshot", json!({}));
    assert_eq!(result["isError"], true);
    assert_eq!(result["content"][0]["text"], "VM is not running");
    assert_eq!(result["structuredContent"]["error"], "VM is not running");
}

#[test]
fn outcome_code_1_is_is_error_and_code_2_is_minus_32602() {
    let fake = FakeExecutor::with_outcome(CmdOutcome {
        code: 1,
        data: json!({ "error": "boom" }),
        human: String::from("boom"),
    });
    let result = call_result(&fake, "key", json!({ "chord": "esc" }));
    assert_eq!(result["isError"], true);
    assert_eq!(result["content"][0]["text"], "boom");
    assert_eq!(result["structuredContent"]["error"], "boom");

    let fake = FakeExecutor::with_outcome(CmdOutcome {
        code: 2,
        data: json!({ "error": "bad chord" }),
        human: String::from("bad chord"),
    });
    let response = call_tool(&fake, "key", json!({ "chord": "esc" }));
    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert_eq!(response["error"]["message"], "bad chord");
}

#[test]
fn invalid_arguments_are_minus_32602_and_never_dispatched() {
    let long_text = "a".repeat(4_001);
    let cases: Vec<(&str, Value)> = vec![
        ("type", json!({ "text": "" })),
        ("type", json!({ "text": long_text })),
        ("click", json!({ "x": -1, "y": 0 })),
        ("click", json!({ "x": 1.5, "y": 0 })),
        ("click", json!({ "x": 32_768, "y": 0 })),
        ("click", json!({ "x": 0, "y": 0, "ref_width": 0 })),
        ("screenshot", json!({ "vm": "../x" })),
        ("screenshot", json!({ "max_width": 10 })),
        ("screenshot", json!({ "max_width": 1.5 })),
        ("key", json!({})),
        ("key", json!({ "chord": "esc", "keymap": "bogus" })),
        ("drag", json!({ "x1": 0, "y1": 0, "x2": 0 })),
        ("vm_status", json!({ "vm": "..\\escape" })),
        ("type", json!({ "text": "hi", "bogus": 1 })),
        ("list_vms", json!({ "vm": "other-vm" })),
        // screenshot region strictness: negatives, floats, zero
        // sizes, missing fields and unknown keys are all -32602.
        (
            "screenshot",
            json!({ "region": { "x": -1, "y": 0, "width": 1, "height": 1 } }),
        ),
        (
            "screenshot",
            json!({ "region": { "x": 0, "y": 0, "width": 1.5, "height": 1 } }),
        ),
        (
            "screenshot",
            json!({ "region": { "x": 0, "y": 0, "width": 0, "height": 1 } }),
        ),
        (
            "screenshot",
            json!({ "region": { "x": 0, "y": 0, "width": 1 } }),
        ),
        (
            "screenshot",
            json!({ "region": { "x": 0, "y": 0, "width": 1, "height": 1, "z": 1 } }),
        ),
        ("screenshot", json!({ "region": "full" })),
        ("screenshot", json!({ "format": "gif" })),
        ("screenshot", json!({ "format": "jpg" })),
        ("screenshot", json!({ "format": 3 })),
        // Destructive snapshots require confirm:true exactly.
        ("snapshot_restore", json!({ "name": "snap-1" })),
        (
            "snapshot_restore",
            json!({ "name": "snap-1", "confirm": false }),
        ),
        (
            "snapshot_restore",
            json!({ "name": "snap-1", "confirm": "true" }),
        ),
        ("snapshot_delete", json!({ "name": "snap-1" })),
        ("snapshot_create", json!({})),
        ("snapshot_create", json!({ "name": "" })),
        // qmp validation.
        ("qmp", json!({})),
        ("qmp", json!({ "command": "query-status" })),
        ("qmp", json!({ "command": {} })),
        ("qmp", json!({ "command": { "execute": "" } })),
        ("qmp", json!({ "command": { "execute": "  " } })),
        ("qmp", json!({ "command": { "execute": 7 } })),
        // Async/lifecycle validation.
        ("vm_suspend", json!({ "wait": "yes" })),
        ("vm_start", json!({ "wait": 1 })),
        ("vm_stop", json!({ "force": "true" })),
        ("job_status", json!({})),
        ("job_status", json!({ "job_id": "" })),
        ("job_status", json!({ "job_id": "job-nope-1" })),
    ];
    for (tool, arguments) in cases {
        let fake = FakeExecutor::ok(json!({}), "ok");
        let response = call_tool(&fake, tool, arguments);
        assert_eq!(
            response["error"]["code"], -32602,
            "{tool} must be -32602, got {response}"
        );
        assert!(
            fake.calls.borrow().is_empty() && fake.capture_calls.borrow().is_empty(),
            "{tool} must not dispatch on invalid arguments"
        );
    }
}

#[test]
fn non_default_vm_reaches_the_executor_on_every_console_tool() {
    // screenshot captures the named VM (no more v1 refusal).
    let fake = FakeExecutor::ok(json!({}), "ok");
    let result = call_result(&fake, "screenshot", json!({ "vm": "other-vm" }));
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["structuredContent"]["vm"], "other-vm");
    assert_eq!(fake.capture_calls.borrow().clone(), vec!["other-vm"]);

    // key / type / click / mouse / drag dispatch with flags.vm set
    // to the named VM (previously refused before dispatch).
    for (tool, arguments) in [
        ("key", json!({ "chord": "esc", "vm": "other-vm" })),
        ("type", json!({ "text": "hi", "vm": "other-vm" })),
        ("click", json!({ "x": 0, "y": 0, "vm": "other-vm" })),
        ("mouse", json!({ "x": 0, "y": 0, "vm": "other-vm" })),
        (
            "drag",
            json!({ "x1": 0, "y1": 0, "x2": 1, "y2": 1, "vm": "other-vm" }),
        ),
        (
            "qmp",
            json!({ "command": { "execute": "query-status" }, "vm": "other-vm" }),
        ),
        ("snapshot_list", json!({ "vm": "other-vm" })),
    ] {
        let fake = FakeExecutor::ok(json!({}), "ok");
        let result = call_result(&fake, tool, arguments);
        assert_eq!(result["isError"], false, "{tool}: {result}");
        assert_eq!(fake.calls.borrow().len(), 1, "{tool} must dispatch");
        assert_eq!(
            fake.calls.borrow()[0].flags.vm.as_deref(),
            Some("other-vm"),
            "{tool} must carry flags.vm"
        );
    }
}

#[test]
fn held_tools_map_to_the_internal_arms_with_the_vm_flag() {
    // key_down / key_up forward the chord untouched and carry vm.
    for (tool, path) in [("key_down", ["key-down"]), ("key_up", ["key-up"])] {
        let fake = FakeExecutor::ok(json!({}), "held");
        let result = call_result(&fake, tool, json!({ "chord": "ctrl+c", "vm": "other-vm" }));
        assert_eq!(result["isError"], false, "{tool}: {result}");
        assert_eq!(fake.calls.borrow().len(), 1, "{tool}");
        assert_eq!(fake.calls.borrow()[0].path, path, "{tool}");
        assert_eq!(fake.calls.borrow()[0].args, ["ctrl+c"], "{tool}");
        assert_eq!(
            fake.calls.borrow()[0].flags.vm.as_deref(),
            Some("other-vm"),
            "{tool} must carry flags.vm"
        );
    }

    // button_down without coordinates presses in place.
    let fake = FakeExecutor::ok(json!({}), "held");
    call_result(
        &fake,
        "button_down",
        json!({ "button": "right", "vm": "other-vm" }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["button-down"]);
    assert_eq!(fake.calls.borrow()[0].args, ["right"]);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // button_down with coordinates resolves them like click
    // (reference pixels scaled to tablet units) and sends
    // button,x,y for the move-then-press series.
    let fake = FakeExecutor::ok(json!({}), "held");
    call_result(
        &fake,
        "button_down",
        json!({
            "button": "left", "x": 960, "y": 540,
            "ref_width": 1920, "ref_height": 1080, "vm": "other-vm",
        }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["button-down"]);
    assert_eq!(fake.calls.borrow()[0].args, ["left", "16383", "16383"]);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // button_up forwards just the button.
    let fake = FakeExecutor::ok(json!({}), "released");
    call_result(
        &fake,
        "button_up",
        json!({ "button": "middle", "vm": "other-vm" }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["button-up"]);
    assert_eq!(fake.calls.borrow()[0].args, ["middle"]);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // release with both lists encodes key:/button: tokens behind
    // the category markers, and carries flags.vm.
    let fake = FakeExecutor::ok(json!({ "released": 2 }), "released");
    call_result(
        &fake,
        "release",
        json!({
            "keys": ["ctrl", "c"], "buttons": ["left"], "vm": "other-vm",
        }),
    );
    assert_eq!(fake.calls.borrow()[0].path, ["release"]);
    assert_eq!(
        fake.calls.borrow()[0].args,
        ["keys:", "key:ctrl", "key:c", "buttons:", "button:left"]
    );
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // release with nothing listed releases everything held for
    // the (default) VM: no tokens at all.
    let fake = FakeExecutor::ok(json!({ "released": 0 }), "released");
    call_result(&fake, "release", json!({}));
    assert_eq!(fake.calls.borrow()[0].path, ["release"]);
    assert!(fake.calls.borrow()[0].args.is_empty());
    assert_eq!(fake.calls.borrow()[0].flags.vm, None);

    // An explicitly empty list stays empty (marker only) and must
    // not widen into release-everything.
    let fake = FakeExecutor::ok(json!({ "released": 0 }), "released");
    call_result(&fake, "release", json!({ "keys": [] }));
    assert_eq!(fake.calls.borrow()[0].args, ["keys:"]);

    // Validation: bad buttons, split coordinates, non-string list
    // entries and empty chords are -32602 before dispatch.
    for (tool, arguments) in [
        ("button_down", json!({ "button": "fourth" })),
        ("button_down", json!({ "button": "left", "x": 1 })),
        ("button_up", json!({})),
        ("key_down", json!({ "chord": "  " })),
        ("release", json!({ "buttons": ["scroll"] })),
        ("release", json!({ "keys": ["ctrl", 7] })),
        ("release", json!({ "keys": "ctrl" })),
    ] {
        let fake = FakeExecutor::ok(json!({}), "ok");
        let response = call_tool(&fake, tool, arguments);
        assert_eq!(
            response["error"]["code"], -32602,
            "{tool} must be -32602, got {response}"
        );
        assert!(
            fake.calls.borrow().is_empty(),
            "{tool} must not dispatch on invalid arguments"
        );
    }
}

#[test]
fn type_secret_types_from_the_source_and_leaks_nothing_back() {
    let secret = "s3cr3t-ü!";
    // The fake's outcome deliberately echoes the secret; the tool
    // must rebuild its result so none of it comes back out.
    let fake = FakeExecutor::ok(
        json!({ "chars_sent": 9, "echo": secret }),
        &format!("Typed {secret}"),
    );
    fake.with_secret("github_token", secret);
    let result = call_result(
        &fake,
        "type_secret",
        json!({ "setting": "github_token", "vm": "other-vm" }),
    );
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["structuredContent"]["chars_sent"], 9);
    assert_eq!(result["structuredContent"]["vm"], "other-vm");
    assert_eq!(result["content"][0]["text"], "Typed 9 character(s).");
    let serialized = result.to_string();
    assert!(
        !serialized.contains(secret),
        "the secret never comes back: {serialized}"
    );
    // ...but the executor received it, as the internal type payload.
    assert_eq!(fake.calls.borrow().len(), 1);
    assert_eq!(fake.calls.borrow()[0].path, ["type"]);
    assert_eq!(fake.calls.borrow()[0].args, [secret]);
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // The audit line carries only the setting and the byte length.
    let line = audit_secret_line("github_token", "other-vm", secret.len());
    assert_eq!(
        line,
        "reims-mcp tool=type_secret vm=other-vm setting=github_token len=10"
    );
    assert!(!line.contains(secret), "audit line leaks: {line}");

    // A failing type collapses to a generic isError: the outcome's
    // human/data (which can quote the unkeyable secret character)
    // is never forwarded.
    let fake = FakeExecutor::with_outcome(CmdOutcome {
        code: 2,
        data: json!({ "error": format!("no key for character '{secret}'") }),
        human: format!("no key for character '{secret}'"),
    });
    fake.with_secret("github_token", secret);
    let result = call_result(&fake, "type_secret", json!({ "setting": "github_token" }));
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["error"], "type_secret_failed");
    let serialized = result.to_string();
    assert!(
        !serialized.contains(secret),
        "a sanitized error never quotes the secret: {serialized}"
    );
}

#[test]
fn type_secret_missing_empty_and_oversized_are_is_errors_without_dispatch() {
    // Absent secret.
    let fake = FakeExecutor::ok(json!({}), "ok");
    let result = call_result(
        &fake,
        "type_secret",
        json!({ "setting": "github_token", "vm": "other-vm" }),
    );
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["error"], "secret_missing");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .expect("text")
            .contains("secret_missing"),
        "{result}"
    );
    assert!(
        fake.calls.borrow().is_empty(),
        "a missing secret dispatches nothing"
    );

    // Empty secret is missing, too.
    let fake = FakeExecutor::ok(json!({}), "ok");
    fake.with_secret("github_token", "");
    let result = call_result(&fake, "type_secret", json!({ "setting": "github_token" }));
    assert_eq!(result["structuredContent"]["error"], "secret_missing");
    assert!(fake.calls.borrow().is_empty());

    // Oversized secret exceeds the type limits: generic isError.
    let fake = FakeExecutor::ok(json!({}), "ok");
    fake.with_secret("github_token", &"a".repeat(4_001));
    let result = call_result(&fake, "type_secret", json!({ "setting": "github_token" }));
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["error"], "secret_too_long");
    assert!(
        !result.to_string().contains(&"a".repeat(64)),
        "an oversized secret is never echoed: {result}"
    );
    assert!(fake.calls.borrow().is_empty());
}

#[test]
fn type_secret_rejects_garbage_settings_and_text_arguments() {
    let long_setting = "a".repeat(65);
    for arguments in [
        json!({ "setting": "" }),
        json!({ "setting": "   " }),
        json!({ "setting": long_setting }),
        json!({ "setting": "bad/setting" }),
        json!({ "setting": "bad setting" }),
        json!({ "setting": 7 }),
        json!({}),
        // The secret is never a tool argument.
        json!({ "setting": "github_token", "text": "hunter2" }),
    ] {
        let fake = FakeExecutor::ok(json!({}), "ok");
        fake.with_secret("github_token", "hunter2");
        let response = call_tool(&fake, "type_secret", arguments.clone());
        assert_eq!(
            response["error"]["code"], -32602,
            "{arguments} must be -32602, got {response}"
        );
        assert!(
            fake.calls.borrow().is_empty(),
            "{arguments} must not dispatch"
        );
    }

    // The env-var spelling of a setting folds case and every
    // non-alphanumeric character to '_'.
    assert_eq!(
        secret_env_name("github-token.v2"),
        "REIMS_MCP_SECRET_GITHUB_TOKEN_V2"
    );
    assert_eq!(
        secret_env_name("Admin_Password9"),
        "REIMS_MCP_SECRET_ADMIN_PASSWORD9"
    );
}

/// The production [`EnvSource`](super::executor::EnvSource) reads the
/// process environment itself: a set `REIMS_MCP_SECRET_<SETTING>`
/// comes back verbatim, an unset one is `None`. The setting name is
/// unique to this test so parallel tests (which read secrets through
/// the fake's map, never the environment) cannot collide with it;
/// the variable is removed again before and after the assertions.
#[test]
fn env_source_reads_the_process_environment_and_misses_cleanly() {
    use super::executor::{EnvSource, SecretSource};

    let setting = "envsource-parity-probe-7f3a";
    let env_name = secret_env_name(setting);
    assert_eq!(env_name, "REIMS_MCP_SECRET_ENVSOURCE_PARITY_PROBE_7F3A");

    // SAFETY: the variable name is unique to this test and no other
    // test reads this name from the environment (the MCP fakes serve
    // secrets from their own map), so setting/removing it here cannot
    // race a reader; the value is removed again below.
    unsafe {
        std::env::remove_var(&env_name);
    }
    let source = EnvSource;
    assert_eq!(
        source.secret(setting),
        None,
        "an unset REIMS_MCP_SECRET_* variable must miss"
    );

    #[expect(
        clippy::disallowed_methods,
        reason = "the test sets one probe variable under the env lock and removes it on exit"
    )]
    unsafe {
        std::env::set_var(&env_name, "probe-secret-value");
    }
    assert_eq!(
        source.secret(setting),
        Some(String::from("probe-secret-value")),
        "a set REIMS_MCP_SECRET_* variable must be read back verbatim"
    );

    unsafe {
        std::env::remove_var(&env_name);
    }
    assert_eq!(
        source.secret(setting),
        None,
        "the probe variable is gone again after removal"
    );
}

#[test]
fn snapshot_restore_without_confirm_is_minus_32602_and_never_dispatches() {
    for tool in ["snapshot_restore", "snapshot_delete"] {
        let fake = FakeExecutor::ok(json!({}), "ok");
        let response = call_tool(&fake, tool, json!({ "name": "snap-1" }));
        assert_eq!(response["error"]["code"], -32602, "{tool}: {response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .expect("message")
                .contains("confirm"),
            "{tool}: {response}"
        );
        assert!(fake.calls.borrow().is_empty(), "{tool} must not dispatch");
    }
}

#[test]
fn async_job_goes_running_then_done_behind_the_gate() {
    let gated = GatedExecutor::new(CmdOutcome {
        code: 0,
        data: json!({ "suspended": true, "vmstate_size": 42 }),
        human: String::from("VM suspended (42 bytes saved)."),
    });

    // Start: acknowledged running with a job id, gate still closed.
    let started = call_result(&gated, "vm_suspend", json!({ "vm": "other-vm" }));
    assert_eq!(started["isError"], false, "{started}");
    assert_eq!(started["structuredContent"]["status"], "running");
    let job_id = started["structuredContent"]["job_id"]
        .as_str()
        .expect("job id")
        .to_owned();

    // Poll while gated: still running, no outcome yet.
    let polling = call_result(&gated, "job_status", json!({ "job_id": job_id }));
    assert_eq!(
        polling["structuredContent"]["status"], "running",
        "{polling}"
    );
    assert_eq!(polling["structuredContent"]["outcome"], Value::Null);
    assert_eq!(polling["isError"], false);

    // Release the gate and poll to completion.
    gated.release_gate();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let finished = loop {
        let result = call_result(&gated, "job_status", json!({ "job_id": job_id }));
        if result["structuredContent"]["status"] == "done" {
            break result;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job never finished: {result}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(finished["isError"], false, "{finished}");
    assert_eq!(finished["structuredContent"]["job_id"], job_id);
    assert_eq!(finished["structuredContent"]["outcome"]["vmstate_size"], 42);
    assert_eq!(finished["structuredContent"]["code"], 0);
    assert_eq!(
        finished["content"][0]["text"],
        "VM suspended (42 bytes saved)."
    );
}

#[test]
fn async_wait_true_returns_the_finished_outcome_with_job_identity() {
    // The synchronous fake completes at once, so wait:true must
    // surface the finished outcome (not the running ack), with
    // job_id/status merged into the structured payload.
    let fake = FakeExecutor::ok(json!({ "resumed": true }), "VM resumed.");
    let result = call_result(
        &fake,
        "vm_resume",
        json!({ "vm": "other-vm", "wait": true }),
    );
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["structuredContent"]["resumed"], true);
    assert_eq!(result["structuredContent"]["status"], "done");
    assert!(
        result["structuredContent"]["job_id"]
            .as_str()
            .expect("job id")
            .starts_with("job-"),
        "{result}"
    );
    assert_eq!(result["content"][0]["text"], "VM resumed.");
}

/// A synthetic 4x2 RGBA frame where pixel (x, y) encodes its own
/// index (y*4+x) in the red channel, so crops can be asserted by
/// pixel value. Encoded as PNG bytes like a real capture.
fn synthetic_4x2_png() -> Vec<u8> {
    let mut image = image::RgbaImage::new(4, 2);
    for y in 0..2 {
        for x in 0..4 {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "test fixture indices are single digits"
            )]
            let index = (y * 4 + x) as u8;
            image.put_pixel(x, y, image::Rgba([index * 16, 0, 0, 255]));
        }
    }
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .expect("synthetic png encodes");
    cursor.into_inner()
}

fn decode_rgba(bytes: &[u8]) -> image::RgbaImage {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .expect("format")
        .decode()
        .expect("decode")
        .to_rgba8()
}

#[test]
fn crop_applies_the_exact_region_before_resize() {
    let shot = process_screenshot(
        &synthetic_4x2_png(),
        1920,
        Some(Region {
            x: 1,
            y: 0,
            width: 2,
            height: 2,
        }),
        ScreenshotFormat::Png,
        None,
        None,
    )
    .expect("exact crop");
    assert_eq!((shot.width, shot.height), (2, 2));
    assert_eq!((shot.source_width, shot.source_height), (4, 2));
    assert_eq!(
        shot.region,
        Some(Region {
            x: 1,
            y: 0,
            width: 2,
            height: 2
        })
    );
    let pixels = decode_rgba(&shot.bytes);
    // Row 0 of the crop is source pixels 1,2 (red 16, 32); row 1 is
    // source pixels 5,6 (red 80, 96).
    assert_eq!(pixels.get_pixel(0, 0).0, [16, 0, 0, 255]);
    assert_eq!(pixels.get_pixel(1, 0).0, [32, 0, 0, 255]);
    assert_eq!(pixels.get_pixel(0, 1).0, [80, 0, 0, 255]);
    assert_eq!(pixels.get_pixel(1, 1).0, [96, 0, 0, 255]);
}

#[test]
fn crop_clamps_a_partially_offscreen_region_to_the_frame() {
    let shot = process_screenshot(
        &synthetic_4x2_png(),
        1920,
        Some(Region {
            x: 3,
            y: 1,
            width: 10,
            height: 10,
        }),
        ScreenshotFormat::Png,
        None,
        None,
    )
    .expect("clamped crop");
    assert_eq!(
        shot.region,
        Some(Region {
            x: 3,
            y: 1,
            width: 1,
            height: 1
        })
    );
    assert_eq!((shot.width, shot.height), (1, 1));
    let pixels = decode_rgba(&shot.bytes);
    // Source pixel (3, 1) is index 7 (red 112).
    assert_eq!(pixels.get_pixel(0, 0).0, [112, 0, 0, 255]);

    // The pure clamp agrees: a negative-side overflow cannot be
    // expressed (coordinates are unsigned), but an overhanging far
    // edge clamps exactly like the integration path above.
    assert_eq!(
        clamp_region(
            Region {
                x: 2,
                y: 0,
                width: 99,
                height: 99,
            },
            4,
            2,
        ),
        Some(Region {
            x: 2,
            y: 0,
            width: 2,
            height: 2
        })
    );
}

#[test]
fn crop_with_an_empty_intersection_is_an_error() {
    let error = process_screenshot(
        &synthetic_4x2_png(),
        1920,
        Some(Region {
            x: 10,
            y: 0,
            width: 2,
            height: 1,
        }),
        ScreenshotFormat::Png,
        None,
        None,
    )
    .expect_err("wholly offscreen region must fail");
    assert!(error.contains("does not intersect"), "{error}");
    // Wholly below the frame is empty too.
    assert_eq!(
        clamp_region(
            Region {
                x: 0,
                y: 2,
                width: 1,
                height: 1,
            },
            4,
            2,
        ),
        None
    );
}

#[test]
fn region_ref_mapping_floors_the_near_edge_and_ceils_the_far_edge() {
    // Source 4x2, reference 3x3: region x=1 w=1 maps near to
    // floor(1*4/3)=1 and far to ceil(2*4/3)=3 (width 2, outward),
    // not to a same-size pixel.
    let mapped = map_region_to_source(
        Region {
            x: 1,
            y: 0,
            width: 1,
            height: 1,
        },
        Some(3),
        Some(3),
        4,
        2,
    );
    assert_eq!(
        mapped,
        Region {
            x: 1,
            y: 0,
            width: 2,
            height: 1
        }
    );

    // Through the full pipeline: a reference-space region over the
    // same 4x2 frame crops source columns 1..3.
    let shot = process_screenshot(
        &synthetic_4x2_png(),
        1920,
        Some(Region {
            x: 1,
            y: 0,
            width: 1,
            height: 2,
        }),
        ScreenshotFormat::Png,
        Some(3),
        Some(3),
    )
    .expect("ref-mapped crop");
    assert_eq!(
        shot.region,
        Some(Region {
            x: 1,
            y: 0,
            width: 2,
            height: 2
        })
    );
    let pixels = decode_rgba(&shot.bytes);
    assert_eq!(pixels.get_pixel(0, 0).0, [16, 0, 0, 255]);
    assert_eq!(pixels.get_pixel(1, 0).0, [32, 0, 0, 255]);

    // An axis without a reference passes through unchanged.
    let mapped = map_region_to_source(
        Region {
            x: 5,
            y: 1,
            width: 2,
            height: 1,
        },
        None,
        Some(2),
        4,
        2,
    );
    assert_eq!(mapped.x, 5);
    assert_eq!(mapped.width, 2);
    // y: floor(1*2/2)=1, far ceil(2*2/2)=2 -> height 1.
    assert_eq!((mapped.y, mapped.height), (1, 1));
}

#[test]
fn jpeg_format_encodes_with_the_jpeg_magic() {
    let shot = process_screenshot(
        &synthetic_4x2_png(),
        1920,
        None,
        ScreenshotFormat::Jpeg,
        None,
        None,
    )
    .expect("jpeg encode");
    assert_eq!(shot.bytes[0..2], [0xFF, 0xD8], "JPEG SOI magic");
    assert_eq!(shot.format, ScreenshotFormat::Jpeg);
    assert_eq!((shot.width, shot.height), (4, 2));
}

#[test]
fn scale_coord_scales_and_clamps() {
    assert_eq!(scale_coord(0, 1920), 0);
    assert_eq!(scale_coord(1920, 1920), 32_767);
    assert_eq!(scale_coord(960, 1920), 16_383);
    assert_eq!(scale_coord(540, 1080), 16_383);
    // Beyond the reference clamps instead of overflowing.
    assert_eq!(scale_coord(99_999, 1920), 32_767);
    assert_eq!(scale_coord(u64::MAX, 1), 32_767);
    // A zero reference (rejected upstream) degrades to a clamp.
    assert_eq!(scale_coord(100, 0), 100);
    assert_eq!(scale_coord(99_999, 0), 32_767);
}

#[test]
fn serve_answers_three_requests_over_ndjson_and_ends_at_eof() {
    let fake = FakeExecutor::ok(json!({ "count": 0 }), "0 VM(s)");
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        initialize_line("2025-06-18"),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        request_line(json!(2), "ping", json!({})),
        request_line(
            json!(3),
            "tools/call",
            json!({ "name": "list_vms", "arguments": {} }),
        ),
    );
    let mut output: Vec<u8> = Vec::new();
    serve(Cursor::new(input.into_bytes()), &mut output, &fake).expect("serve ends at EOF");
    let text = String::from_utf8(output).expect("utf8 output");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        3,
        "3 responses, no line for the notification: {text}"
    );
    let replies: Vec<Value> = lines
        .iter()
        .map(|line| serde_json::from_str(line).expect("reply is JSON"))
        .collect();
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[1]["id"], 2);
    assert_eq!(replies[2]["id"], 3);
    assert_eq!(replies[2]["result"]["structuredContent"]["count"], 0);
}

/// A fake rooted at `root` whose clone/delete outcomes emulate
/// the real filesystem effects, for the session-tool tests.
fn session_fake(root: &std::path::Path, outcome: CmdOutcome) -> FakeExecutor {
    let mut fake = FakeExecutor::with_outcome(outcome);
    fake.root = root.to_path_buf();
    fake.emulate_vm_folders = true;
    fake
}

fn clone_ok_outcome(name: &str) -> CmdOutcome {
    CmdOutcome {
        code: 0,
        data: json!({
            "cloned": true,
            "source": "base-vm",
            "name": name,
            "mac": "52:54:00:AA:BB:CC",
            "backing_file": "C:\\portable\\vms\\base-vm\\disk.qcow2",
            "virtual_bytes": 137_438_953_472_u64,
        }),
        human: format!(
            "Cloned base-vm -> {name} (MAC 52:54:00:AA:BB:CC, backing C:\\portable\\vms\\base-vm\\disk.qcow2)."
        ),
    }
}

#[test]
fn session_clone_dispatches_vm_clone_and_writes_the_marker() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let fake = session_fake(root, clone_ok_outcome("work-1"));
    let result = call_result(
        &fake,
        "session_clone",
        json!({ "vm": "base-vm", "name": "work-1" }),
    );
    assert_eq!(result["isError"], false, "{result}");
    // The clone outcome's fields are forwarded, plus marker:true.
    assert_eq!(result["structuredContent"]["name"], "work-1");
    assert_eq!(result["structuredContent"]["source"], "base-vm");
    assert_eq!(result["structuredContent"]["marker"], true);
    assert_eq!(result["structuredContent"]["mac"], "52:54:00:AA:BB:CC");
    assert_eq!(
        result["structuredContent"]["backing_file"],
        "C:\\portable\\vms\\base-vm\\disk.qcow2"
    );
    assert_eq!(
        result["structuredContent"]["virtual_bytes"],
        137_438_953_472_u64
    );
    // The source travelled as flags.vm (the CLI's target_vm) and
    // the requested name positionally.
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].path, ["vm", "clone"]);
        assert_eq!(calls[0].args, ["work-1"]);
        assert_eq!(calls[0].flags.vm.as_deref(), Some("base-vm"));
    }
    // The marker landed in the clone folder with the source recorded.
    let marker_path = root.join("vms/work-1").join(SESSION_MARKER_FILE);
    assert!(marker_path.is_file(), "marker written: {result}");
    let marker: SessionMarker =
        serde_json::from_str(&std::fs::read_to_string(&marker_path).expect("marker"))
            .expect("marker parses");
    assert_eq!(marker.source_vm, "base-vm");
    assert!(!marker.created_at.is_empty(), "created_at recorded");
    assert!(
        marker.created_at.ends_with('Z'),
        "created_at is a UTC label: {}",
        marker.created_at
    );
}

#[test]
fn session_clone_without_a_name_lets_the_cli_pick_the_default() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    // No positional name goes down; the CLI path's default name
    // arrives in the outcome (here: base-vm-clone).
    let fake = session_fake(root, clone_ok_outcome("base-vm-clone"));
    let result = call_result(&fake, "session_clone", json!({ "vm": "base-vm" }));
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["structuredContent"]["name"], "base-vm-clone");
    assert_eq!(result["structuredContent"]["marker"], true);
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["vm", "clone"]);
        assert!(calls[0].args.is_empty(), "no positional name dispatched");
        assert_eq!(calls[0].flags.vm.as_deref(), Some("base-vm"));
    }
    assert!(
        root.join("vms/base-vm-clone")
            .join(SESSION_MARKER_FILE)
            .is_file(),
        "marker written into the default-named clone"
    );
}

#[test]
fn session_clone_failure_writes_no_marker_and_usage_is_minus_32602() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    // A refused clone (source running) comes back as-is, isError,
    // and no marker is written anywhere.
    let fake = session_fake(
        root,
        CmdOutcome {
            code: 1,
            data: json!({
                "error": "VM base-vm is running; stop it before cloning",
                "cloned": false,
                "source": "base-vm",
                "name": "work-1",
            }),
            human: String::from("VM base-vm is running; stop it before cloning"),
        },
    );
    let result = call_result(
        &fake,
        "session_clone",
        json!({ "vm": "base-vm", "name": "work-1" }),
    );
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["cloned"], false);
    assert!(
        !root.join("vms/work-1").join(SESSION_MARKER_FILE).exists(),
        "a refused clone writes no marker"
    );

    // A usage outcome from the clone (unsafe name) is -32602,
    // matching every other tool's outcome mapping.
    let fake = session_fake(
        root,
        CmdOutcome {
            code: 2,
            data: json!({ "error": "unsafe clone name '../x'" }),
            human: String::from("unsafe clone name '../x'"),
        },
    );
    let response = call_tool(
        &fake,
        "session_clone",
        json!({ "vm": "base-vm", "name": "fine-name" }),
    );
    assert_eq!(response["error"]["code"], -32602, "{response}");
}

#[test]
fn session_marker_roundtrip_distinguishes_missing_valid_and_broken() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm_dir = root.join("vms/work-1");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");

    // Absent marker.
    assert_eq!(
        check_session_marker(root, "work-1"),
        SessionMarkerCheck::Missing
    );

    // Written marker round-trips.
    write_session_marker(root, "work-1", "base-vm").expect("write marker");
    match check_session_marker(root, "work-1") {
        SessionMarkerCheck::Valid(marker) => {
            assert_eq!(marker.source_vm, "base-vm");
            assert!(!marker.created_at.is_empty());
        }
        other => panic!("expected Valid, got {other:?}"),
    }

    // Broken JSON is Invalid (never Valid, never Missing).
    std::fs::write(vm_dir.join(SESSION_MARKER_FILE), "{not json").expect("corrupt marker");
    assert!(
        matches!(
            check_session_marker(root, "work-1"),
            SessionMarkerCheck::Invalid(_)
        ),
        "broken JSON must be Invalid"
    );

    // JSON without a source_vm is Invalid too.
    std::fs::write(
        vm_dir.join(SESSION_MARKER_FILE),
        json!({ "created_at": "x" }).to_string(),
    )
    .expect("marker without source");
    assert!(
        matches!(
            check_session_marker(root, "work-1"),
            SessionMarkerCheck::Invalid(_)
        ),
        "missing source_vm must be Invalid"
    );

    // An unsafe source_vm (path traversal) is Invalid as well.
    std::fs::write(
        vm_dir.join(SESSION_MARKER_FILE),
        json!({ "source_vm": "../escape", "created_at": "x" }).to_string(),
    )
    .expect("marker with unsafe source");
    assert!(
        matches!(
            check_session_marker(root, "work-1"),
            SessionMarkerCheck::Invalid(_)
        ),
        "unsafe source_vm must be Invalid"
    );
    assert_eq!(
        session_marker_path(root, "work-1"),
        vm_dir.join(SESSION_MARKER_FILE)
    );
}

#[test]
fn session_delete_without_a_marker_refuses_and_never_dispatches() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    // An ordinary (non-session) VM folder: no marker.
    let vm_dir = root.join("vms/base-vm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let fake = session_fake(
        root,
        CmdOutcome {
            code: 0,
            data: json!({ "deleted": true, "name": "base-vm" }),
            human: String::from("VM base-vm deleted."),
        },
    );
    let result = call_result(&fake, "session_delete", json!({ "vm": "base-vm" }));
    assert_eq!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().expect("text");
    assert!(
        text.contains("not an MCP session clone"),
        "refusal names the ownership rule: {text}"
    );
    assert_eq!(
        result["structuredContent"]["error"],
        "not_an_mcp_session_clone"
    );
    assert_eq!(result["structuredContent"]["deleted"], false);
    assert!(
        fake.calls.borrow().is_empty(),
        "delete must NOT be dispatched without a marker"
    );
    assert!(vm_dir.is_dir(), "the VM folder is untouched");
}

#[test]
fn session_delete_with_a_broken_marker_refuses_and_never_dispatches() {
    for contents in [
        "{not json".to_owned(),
        // Parses, but carries no source_vm.
        json!({ "created_at": "2026-01-01T00:00:00Z" }).to_string(),
    ] {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let vm_dir = root.join("vms/work-1");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join(SESSION_MARKER_FILE), &contents).expect("marker");
        let fake = session_fake(
            root,
            CmdOutcome {
                code: 0,
                data: json!({ "deleted": true, "name": "work-1" }),
                human: String::from("VM work-1 deleted."),
            },
        );
        let result = call_result(&fake, "session_delete", json!({ "vm": "work-1" }));
        assert_eq!(result["isError"], true, "{contents}: {result}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .expect("text")
                .contains("not an MCP session clone"),
            "{contents}: {result}"
        );
        assert!(
            fake.calls.borrow().is_empty(),
            "delete must NOT be dispatched with a broken marker: {contents}"
        );
        assert!(vm_dir.is_dir(), "the VM folder is untouched: {contents}");
    }
}

#[test]
fn session_delete_with_a_valid_marker_dispatches_yes_without_keep_files() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm_dir = root.join("vms/work-1");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    write_session_marker(root, "work-1", "base-vm").expect("marker");
    let fake = session_fake(
        root,
        CmdOutcome {
            code: 0,
            data: json!({
                "deleted": true,
                "existed": true,
                "keep_files": false,
                "name": "work-1",
                "vm_dir_removed": true,
            }),
            human: String::from("VM work-1 deleted."),
        },
    );
    let result = call_result(&fake, "session_delete", json!({ "vm": "work-1" }));
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["structuredContent"]["deleted"], true);
    assert_eq!(result["structuredContent"]["source_vm"], "base-vm");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].path, ["vm", "delete"]);
        assert!(
            calls[0].flags.yes,
            "the call itself is the confirmation: --yes is set"
        );
        assert!(
            !calls[0].flags.keep_files,
            "--keep-files is never set: the whole folder goes away"
        );
        assert_eq!(calls[0].flags.vm.as_deref(), Some("work-1"));
    }
    // The real delete removes the folder whole; the emulated one
    // did too, marker included.
    assert!(!vm_dir.exists(), "clone folder (and its marker) removed");
}

#[test]
fn session_delete_failure_leaves_the_marker_in_place() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm_dir = root.join("vms/work-1");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    write_session_marker(root, "work-1", "base-vm").expect("marker");
    let fake = session_fake(
        root,
        CmdOutcome {
            code: 1,
            data: json!({
                "error": "VM is running; stop it before deleting",
                "deleted": false,
                "running": true,
                "name": "work-1",
            }),
            human: String::from("VM is running; stop it before deleting"),
        },
    );
    let result = call_result(&fake, "session_delete", json!({ "vm": "work-1" }));
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["running"], true);
    assert_eq!(fake.calls.borrow().len(), 1, "the delete was attempted");
    assert!(fake.calls.borrow()[0].flags.yes);
    assert!(
        vm_dir.join(SESSION_MARKER_FILE).is_file(),
        "a refused delete keeps the marker (and the clone)"
    );
}

#[test]
fn session_tool_arguments_are_validated_before_dispatch() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    for (tool, arguments) in [
        // session_clone name must be a safe single component.
        (
            "session_clone",
            json!({ "vm": "base-vm", "name": "../escape" }),
        ),
        ("session_clone", json!({ "vm": "base-vm", "name": "  " })),
        ("session_clone", json!({ "vm": "base-vm", "name": 7 })),
        ("session_clone", json!({ "vm": "../escape" })),
        ("session_clone", json!({ "name": "ok-name", "bogus": 1 })),
        // session_delete requires an explicit, safe vm.
        ("session_delete", json!({})),
        ("session_delete", json!({ "vm": "" })),
        ("session_delete", json!({ "vm": "../escape" })),
        ("session_delete", json!({ "vm": 7 })),
        ("session_delete", json!({ "vm": "work-1", "confirm": true })),
    ] {
        let fake = session_fake(root, clone_ok_outcome("work-1"));
        let response = call_tool(&fake, tool, arguments.clone());
        assert_eq!(
            response["error"]["code"], -32602,
            "{tool} {arguments} must be -32602, got {response}"
        );
        assert!(
            fake.calls.borrow().is_empty(),
            "{tool} must not dispatch on invalid arguments"
        );
    }
}

#[test]
fn mcp_root_parsing_accepts_only_portable() {
    assert_eq!(parse_mcp_root(&[]), Ok(crate::fsutil::portable_root()));

    let separate = vec![String::from("--portable"), String::from("/tmp/x")];
    assert_eq!(parse_mcp_root(&separate), Ok(PathBuf::from("/tmp/x")));

    let joined = vec![String::from("--portable=/tmp/y")];
    assert_eq!(parse_mcp_root(&joined), Ok(PathBuf::from("/tmp/y")));

    for bad in [
        vec![String::from("--bogus")],
        vec![String::from("--portable")],
        vec![String::from("--portable=")],
        vec![String::from("positional")],
    ] {
        assert!(
            parse_mcp_root(&bad).is_err(),
            "{bad:?} must be a usage error"
        );
    }
}

/// `wait: true` on a job that never settles returns at the deadline with the
/// job id (the tool answers "still running"), instead of blocking the single
/// stdio loop forever.
#[test]
fn wait_true_gives_up_at_the_deadline_and_reports_the_job_id() {
    use super::await_job_within;
    use std::time::{Duration, Instant};

    let gated = GatedExecutor::new(CmdOutcome {
        code: 0,
        data: json!({ "suspended": true }),
        human: String::from("VM suspended."),
    });
    let job_id = gated
        .start_job(&["vm", "suspend"], Vec::new(), &Flags::default())
        .expect("job starts");
    let started = Instant::now();
    let snapshot = await_job_within(&gated, &job_id, Duration::from_millis(80))
        .expect("polling an existing job works");
    assert!(
        snapshot.is_none(),
        "the gated job cannot settle, so the wait returns without an outcome"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the wait returned at its deadline, not never"
    );
    // The job is still addressable by the same id after the wait gave up.
    assert_eq!(
        gated.job_status(&job_id).expect("job exists").status,
        "running"
    );
    gated.release_gate();
}

/// One oversized stdin line and one invalid-UTF-8 line are each answered
/// with a parse error, and the server keeps serving the valid requests
/// around them (the old read_line died on both).
#[test]
fn serve_caps_an_oversized_line_and_survives_invalid_utf8() {
    use super::MAX_LINE_BYTES;

    let fake = FakeExecutor::ok(json!({}), "ok");
    let mut input: Vec<u8> = vec![b'a'; MAX_LINE_BYTES + 32];
    input.push(b'\n');
    input.extend_from_slice(request_line(json!(9), "ping", json!({})).as_bytes());
    input.push(b'\n');
    input.extend_from_slice(&[0xFF, 0xFE]);
    input.push(b'\n');
    input.extend_from_slice(request_line(json!(10), "ping", json!({})).as_bytes());
    input.push(b'\n');

    let mut output: Vec<u8> = Vec::new();
    serve(Cursor::new(input), &mut output, &fake).expect("serve keeps going");
    let text = String::from_utf8(output).expect("utf8 output");
    let replies: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("reply is JSON"))
        .collect();
    assert_eq!(replies.len(), 4, "{text}");
    assert_eq!(replies[0]["error"]["code"], -32700, "{text}");
    assert_eq!(replies[1]["id"], 9, "{text}");
    assert_eq!(replies[2]["error"]["code"], -32700, "{text}");
    assert_eq!(replies[3]["id"], 10, "{text}");
}
