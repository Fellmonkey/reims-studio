//! Tests for the Stream profile, App windows and guest window-list MCP
//! tools: dispatch mapping, strict argument validation, the `app_remove`
//! confirm gate, schema advertisement, outcome mapping and content-free
//! audit lines.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::call_tool;
use super::executor::{Executor, JobSnapshot};
use super::tools_schema::tools_list;
use crate::cli_cmd::{CmdOutcome, Flags};

#[derive(Debug, Clone)]
struct RecordedCall {
    path: Vec<String>,
    args: Vec<String>,
    flags: Flags,
}

struct RecordingExecutor {
    calls: RefCell<Vec<RecordedCall>>,
    outcome: CmdOutcome,
    root: PathBuf,
}

impl RecordingExecutor {
    fn ok(data: Value, human: &str) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            outcome: CmdOutcome {
                code: 0,
                data,
                human: human.to_owned(),
            },
            root: std::env::temp_dir(),
        }
    }

    fn with_outcome(outcome: CmdOutcome) -> Self {
        let mut executor = Self::ok(Value::Null, "");
        executor.outcome = outcome;
        executor
    }
}

impl Executor for RecordingExecutor {
    fn execute(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> CmdOutcome {
        self.calls.borrow_mut().push(RecordedCall {
            path: path.iter().map(|part| (*part).to_owned()).collect(),
            args,
            flags: flags.clone(),
        });
        self.outcome.clone()
    }

    fn capture_png(&self, _vm: &str) -> Result<Vec<u8>, String> {
        Err(String::from("not used"))
    }

    fn start_job(
        &self,
        _path: &[&str],
        _args: Vec<String>,
        _flags: &Flags,
    ) -> Result<String, String> {
        Err(String::from("not used"))
    }

    fn job_status(&self, _job_id: &str) -> Result<JobSnapshot, String> {
        Err(String::from("not used"))
    }

    fn portable_root(&self) -> &Path {
        &self.root
    }
}

fn call(exec: &dyn Executor, name: &str, arguments: Value) -> Result<Value, String> {
    call_tool(Some(&json!({ "name": name, "arguments": arguments })), exec)
}

fn tool_by_name<'a>(tools: &'a [Value], name: &str) -> &'a Value {
    tools
        .iter()
        .find(|tool| tool["name"] == name)
        .unwrap_or_else(|| panic!("tool {name} missing from tools/list"))
}

#[test]
fn tools_list_includes_the_stream_app_and_windows_tools_in_order() {
    let tools = tools_list();
    let tools = tools.as_array().expect("tool list is an array");
    let names: Vec<&str> = tools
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
            "session_delete",
            "stream_status",
            "stream_start",
            "stream_view",
            "stream_pause",
            "stream_resume",
            "app_list",
            "app_install",
            "app_open",
            "app_sync",
            "app_remove",
            "windows_list",
        ]
    );

    for (name, required) in [
        ("stream_status", json!([])),
        ("stream_start", json!([])),
        ("stream_view", json!(["view"])),
        ("stream_pause", json!([])),
        ("stream_resume", json!([])),
        ("app_list", json!([])),
        ("app_install", json!(["path"])),
        ("app_open", json!(["target"])),
        ("app_sync", json!([])),
        ("app_remove", json!(["bundle", "confirm"])),
        ("windows_list", json!([])),
    ] {
        let schema = &tool_by_name(tools, name)["inputSchema"];
        assert_eq!(schema["additionalProperties"], false, "{name}");
        assert_eq!(schema["required"], required, "{name}");
        let properties = schema["properties"].as_object().expect("properties");
        assert!(
            properties.contains_key("vm"),
            "{name} must accept an optional vm"
        );
    }

    for name in ["stream_start", "stream_view"] {
        let view = &tool_by_name(tools, name)["inputSchema"]["properties"]["view"];
        assert_eq!(view["type"], "string", "{name}");
        assert_eq!(view["enum"], json!(["app_windows", "mac_mode"]), "{name}");
    }
    assert_eq!(
        tool_by_name(tools, "app_remove")["inputSchema"]["properties"]["confirm"]["type"],
        "boolean"
    );
    for (name, field) in [("app_install", "path"), ("app_open", "target")] {
        let property = &tool_by_name(tools, name)["inputSchema"]["properties"][field];
        assert_eq!(property["type"], "string", "{name}");
        assert_eq!(property["minLength"], 1, "{name}");
    }
}

#[test]
fn stream_and_app_tools_dispatch_the_exact_cli_commands() {
    // stream_status: default VM and named VM.
    let fake = RecordingExecutor::ok(json!({ "phase": "idle" }), "idle");
    let result = call(&fake, "stream_status", json!({})).expect("ok");
    assert_eq!(result["isError"], false);
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].path, ["stream", "status"]);
        assert!(calls[0].args.is_empty());
        assert_eq!(calls[0].flags.vm, None);
    }
    let fake = RecordingExecutor::ok(json!({}), "ok");
    call(&fake, "stream_status", json!({ "vm": "other-vm" })).expect("ok");
    assert_eq!(fake.calls.borrow()[0].flags.vm.as_deref(), Some("other-vm"));

    // stream_start: optional view travels as the positional argument.
    let fake = RecordingExecutor::ok(json!({ "started": true }), "started");
    call(&fake, "stream_start", json!({})).expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["stream", "start"]);
        assert!(calls[0].args.is_empty());
        assert_eq!(calls[0].flags.vm, None);
    }
    for view in ["app_windows", "mac_mode"] {
        let fake = RecordingExecutor::ok(json!({}), "ok");
        call(
            &fake,
            "stream_start",
            json!({ "view": view, "vm": "other-vm" }),
        )
        .expect("ok");
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["stream", "start"]);
        assert_eq!(calls[0].args, [view]);
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"));
    }

    // stream_view: required view positional.
    let fake = RecordingExecutor::ok(json!({}), "switched");
    call(
        &fake,
        "stream_view",
        json!({ "view": "mac_mode", "vm": "other-vm" }),
    )
    .expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["stream", "view"]);
        assert_eq!(calls[0].args, ["mac_mode"]);
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"));
    }

    // stream_pause / stream_resume.
    for (tool, verb) in [("stream_pause", "pause"), ("stream_resume", "resume")] {
        let fake = RecordingExecutor::ok(json!({}), "ok");
        call(&fake, tool, json!({ "vm": "other-vm" })).expect("ok");
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["stream", verb], "{tool}");
        assert!(calls[0].args.is_empty(), "{tool}");
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"), "{tool}");
    }

    // app_list / app_sync.
    let fake = RecordingExecutor::ok(json!({ "apps": [] }), "no apps");
    call(&fake, "app_list", json!({ "vm": "other-vm" })).expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["app", "list"]);
        assert!(calls[0].args.is_empty());
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"));
    }
    let fake = RecordingExecutor::ok(json!({}), "synced");
    call(&fake, "app_sync", json!({ "vm": "other-vm" })).expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["app", "sync"]);
        assert!(calls[0].args.is_empty());
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"));
    }

    // app_install: path passed verbatim as one positional argument.
    let path = "C:\\Users\\demo\\Installers\\Foo Bar.dmg";
    let fake = RecordingExecutor::ok(json!({}), "installing");
    call(
        &fake,
        "app_install",
        json!({ "path": path, "vm": "other-vm" }),
    )
    .expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["app", "install"]);
        assert_eq!(calls[0].args, [path]);
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"));
        assert!(!calls[0].flags.yes);
    }

    // app_open: target passed verbatim as one positional argument.
    let fake = RecordingExecutor::ok(json!({}), "opening");
    call(
        &fake,
        "app_open",
        json!({ "target": "com.apple.Safari", "vm": "other-vm" }),
    )
    .expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["app", "open"]);
        assert_eq!(calls[0].args, ["com.apple.Safari"]);
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"));
    }

    // app_remove: confirm:true sets --yes and the bundle is the positional argument.
    let fake = RecordingExecutor::ok(json!({}), "removed");
    call(
        &fake,
        "app_remove",
        json!({ "bundle": "com.example.Foo", "confirm": true, "vm": "other-vm" }),
    )
    .expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["app", "remove"]);
        assert_eq!(calls[0].args, ["com.example.Foo"]);
        assert!(calls[0].flags.yes, "app_remove must set --yes");
        assert_eq!(calls[0].flags.vm.as_deref(), Some("other-vm"));
    }

    // windows_list: local windows list command.
    let fake = RecordingExecutor::ok(json!({ "windows": [] }), "Windows in VM work: 0");
    call(&fake, "windows_list", json!({ "vm": "work" })).expect("ok");
    {
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].path, ["windows", "list"]);
        assert!(calls[0].args.is_empty());
        assert_eq!(calls[0].flags.vm.as_deref(), Some("work"));
    }
    let fake = RecordingExecutor::ok(json!({}), "ok");
    call(&fake, "windows_list", json!({})).expect("ok");
    assert_eq!(fake.calls.borrow()[0].flags.vm, None);
}

#[test]
fn stream_and_app_tools_reject_invalid_arguments_before_dispatch() {
    let long_bundle = "a".repeat(129);
    let cases: Vec<(&str, Value)> = vec![
        ("stream_status", json!({ "vm": "../x" })),
        ("stream_status", json!({ "bogus": 1 })),
        ("stream_start", json!({ "view": "bogus" })),
        ("stream_start", json!({ "view": 7 })),
        (
            "stream_start",
            json!({ "view": "mac_mode", "vm": "..\\escape" }),
        ),
        ("stream_view", json!({})),
        ("stream_view", json!({ "view": "" })),
        ("stream_view", json!({ "view": "fullscreen" })),
        ("stream_view", json!({ "view": 1 })),
        ("stream_view", json!({ "view": "mac_mode", "vm": "../x" })),
        ("stream_pause", json!({ "force": true })),
        ("stream_pause", json!({ "vm": "../x" })),
        ("stream_resume", json!({ "vm": true })),
        ("app_list", json!({ "vm": "a/b" })),
        ("app_list", json!({ "extra": 1 })),
        ("app_install", json!({})),
        ("app_install", json!({ "path": "" })),
        ("app_install", json!({ "path": "   " })),
        ("app_install", json!({ "path": "a\nb.dmg" })),
        ("app_install", json!({ "path": 7 })),
        ("app_install", json!({ "path": "a.dmg", "vm": "../x" })),
        ("app_open", json!({})),
        ("app_open", json!({ "target": "" })),
        ("app_open", json!({ "target": "com.example\u{0}" })),
        (
            "app_open",
            json!({ "target": "com.example.Foo", "vm": "../x" }),
        ),
        ("app_sync", json!({ "args": [] })),
        ("app_remove", json!({ "confirm": true })),
        ("app_remove", json!({ "bundle": "", "confirm": true })),
        (
            "app_remove",
            json!({ "bundle": "com.example\u{7}", "confirm": true }),
        ),
        (
            "app_remove",
            json!({ "bundle": long_bundle, "confirm": true }),
        ),
        ("app_remove", json!({ "bundle": "com.example.Foo" })),
        (
            "app_remove",
            json!({ "bundle": "com.example.Foo", "confirm": false }),
        ),
        (
            "app_remove",
            json!({ "bundle": "com.example.Foo", "confirm": "true" }),
        ),
        (
            "app_remove",
            json!({ "bundle": "com.example.Foo", "confirm": 1 }),
        ),
        (
            "app_remove",
            json!({ "bundle": "com.example.Foo", "confirm": true, "extra": 1 }),
        ),
        (
            "app_remove",
            json!({ "bundle": "com.example.Foo", "confirm": true, "vm": "../x" }),
        ),
        ("windows_list", json!({ "vm": "../x" })),
        ("windows_list", json!({ "title": "x" })),
    ];
    for (tool, arguments) in cases {
        let fake = RecordingExecutor::ok(json!({}), "ok");
        let error = call(&fake, tool, arguments.clone())
            .expect_err(&format!("{tool} {arguments} must be rejected"));
        assert!(
            fake.calls.borrow().is_empty(),
            "{tool} dispatched despite invalid arguments {arguments}: {error}"
        );
    }

    // The confirm gate message follows the snapshot tools' wording.
    let fake = RecordingExecutor::ok(json!({}), "ok");
    let error = call(&fake, "app_remove", json!({ "bundle": "com.example.Foo" }))
        .expect_err("missing confirm");
    assert!(
        error.contains("confirm must be true"),
        "unexpected message: {error}"
    );
}

#[test]
fn stream_and_app_tools_map_outcomes_to_tool_results() {
    // Success carries the human text and the structured payload.
    let fake = RecordingExecutor::ok(
        json!({ "vm": "work", "seq": 7, "stale": false, "windows": [] }),
        "Windows in VM work: 0",
    );
    let result = call(&fake, "windows_list", json!({ "vm": "work" })).expect("result");
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["content"][0]["text"], "Windows in VM work: 0");
    assert_eq!(result["structuredContent"]["windows"], json!([]));
    assert_eq!(result["structuredContent"]["vm"], "work");

    // An operational failure is an isError result, not a JSON-RPC error.
    let message = "guest bridge is not running for VM work; start the VM first";
    let fake = RecordingExecutor::with_outcome(CmdOutcome {
        code: 1,
        data: json!({ "error": message }),
        human: message.to_owned(),
    });
    let result = call(&fake, "windows_list", json!({ "vm": "work" })).expect("result");
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["content"][0]["text"], message);
    assert_eq!(result["structuredContent"]["error"], message);

    // A Stream control command without the running GUI fails as isError.
    let fake = RecordingExecutor::with_outcome(CmdOutcome {
        code: 1,
        data: json!({ "error": "stream pause needs the running launcher instance: open Reims Studio first" }),
        human: String::from(
            "stream pause needs the running launcher instance: open Reims Studio first",
        ),
    });
    let result = call(&fake, "stream_pause", json!({})).expect("result");
    assert_eq!(result["isError"], true, "{result}");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .expect("text")
            .contains("running launcher instance"),
        "{result}"
    );

    // A usage outcome (code 2) is -32602, i.e. Err from call_tool.
    let fake = RecordingExecutor::with_outcome(CmdOutcome {
        code: 2,
        data: json!({ "error": "app install: bad path" }),
        human: String::from("app install: bad path"),
    });
    let error = call(&fake, "app_install", json!({ "path": "relative.dmg" }))
        .expect_err("usage outcome is -32602");
    assert_eq!(error, "app install: bad path");
}

#[test]
fn audit_lines_for_stream_and_app_tools_are_content_free() {
    let fake = RecordingExecutor::ok(json!({}), "ok");
    let as_map = |value: Value| -> Map<String, Value> {
        value.as_object().cloned().expect("object arguments")
    };

    let cases = [
        (
            "app_install",
            json!({ "path": "/Users/demo/Secret Installer.dmg", "vm": "other-vm" }),
            "reims-mcp tool=app_install vm=other-vm len=0",
            vec!["/Users/demo", "Secret", "Secret Installer.dmg"],
        ),
        (
            "app_open",
            json!({ "target": "com.example.SecretApp", "vm": "other-vm" }),
            "reims-mcp tool=app_open vm=other-vm len=0",
            vec!["com.example.SecretApp", "SecretApp"],
        ),
        (
            "app_remove",
            json!({ "bundle": "com.example.SecretApp", "confirm": true, "vm": "other-vm" }),
            "reims-mcp tool=app_remove vm=other-vm len=0",
            vec!["com.example.SecretApp", "SecretApp"],
        ),
        (
            "windows_list",
            json!({ "vm": "other-vm", "title": "Confidential Document" }),
            "reims-mcp tool=windows_list vm=other-vm len=0",
            vec!["Confidential", "Confidential Document"],
        ),
        (
            "stream_view",
            json!({ "view": "mac_mode", "vm": "other-vm" }),
            "reims-mcp tool=stream_view vm=other-vm len=0",
            vec!["mac_mode"],
        ),
        (
            "stream_status",
            json!({ "vm": "../escape" }),
            &format!(
                "reims-mcp tool=stream_status vm={} len=0",
                reims_engine_mgr::DEFAULT_VM
            ),
            vec!["../escape", "escape"],
        ),
    ];
    for (tool, arguments, expected, forbidden) in cases {
        let line = super::audit_line(tool, &as_map(arguments), &fake);
        assert_eq!(line, expected, "{tool}");
        for secret in forbidden {
            assert!(
                !line.contains(secret),
                "{tool} audit line leaked {secret:?}: {line}"
            );
        }
    }
}
