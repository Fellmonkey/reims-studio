//! Schema <-> parser contract for the MCP tools.
//!
//! `tools_list()` advertises each tool's JSON schema, while `call_tool`
//! dispatches to implementations whose first gate is `check_allowed`. Probing
//! each tool with one schema property at a time (against a no-op executor)
//! proves the two lists agree without running a VM: an advertised argument
//! must reach past the allowlist, and an unadvertised one must be rejected.
//! A tool that forgets its allowlist, or a schema that advertises a renamed
//! argument, fails here.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::call_tool;
use super::executor::{Executor, JobSnapshot};
use super::tools_schema::tools_list;
use crate::cli_cmd::{CmdOutcome, Flags};

/// Executor that records nothing and never touches a VM.
struct Noop {
    root: PathBuf,
}

impl Executor for Noop {
    fn execute(&self, _path: &[&str], _args: Vec<String>, _flags: &Flags) -> CmdOutcome {
        CmdOutcome::ok(Value::Null, String::new())
    }

    fn capture_png(&self, _vm: &str) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }

    fn start_job(
        &self,
        _path: &[&str],
        _args: Vec<String>,
        _flags: &Flags,
    ) -> Result<String, String> {
        Ok(String::from("job-1"))
    }

    fn job_status(&self, _job_id: &str) -> Result<JobSnapshot, String> {
        Err(String::from("no job"))
    }

    fn portable_root(&self) -> &Path {
        &self.root
    }
}

/// A value of the schema's declared type; deeper rules may still reject it,
/// which is fine - the probe only cares whether it is *known*.
fn dummy(schema: &Value) -> Value {
    match schema.get("type").and_then(Value::as_str) {
        Some("string") => Value::String(String::from("x")),
        Some("integer") => json!(1),
        Some("boolean") => json!(true),
        Some("object") => json!({}),
        Some("array") => json!([]),
        _ => Value::Null,
    }
}

/// One tool call with the given arguments.
fn call(name: &str, arguments: Value, exec: &Noop) -> Result<Value, String> {
    call_tool(Some(&json!({ "name": name, "arguments": arguments })), exec)
}

#[test]
fn advertised_tool_arguments_are_the_ones_the_parsers_accept() {
    let directory = std::env::temp_dir().join(format!("mcp-contract-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("temp root");
    let exec = Noop {
        root: directory.clone(),
    };
    let tools = tools_list();
    let tools = tools.as_array().expect("tool list is an array");
    assert!(!tools.is_empty(), "no tools advertised");
    let mut problems = Vec::new();
    for tool in tools {
        let name = tool.get("name").and_then(Value::as_str).expect("tool name");
        let schema = tool.get("inputSchema").expect("input schema");
        // An unadvertised argument must be rejected, not silently ignored.
        match call(name, json!({ "__ratchet_probe": 1 }), &exec) {
            Err(error) if error.starts_with("unknown argument") => {}
            other => problems.push(format!(
                "{name}: an unknown argument is not rejected ({other:?})"
            )),
        }
        // Every advertised argument must reach past the allowlist.
        for (property, property_schema) in schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties")
        {
            let mut arguments = Map::new();
            arguments.insert(property.clone(), dummy(property_schema));
            if let Err(error) = call(name, Value::Object(arguments), &exec)
                && error.starts_with("unknown argument")
            {
                problems.push(format!(
                    "{name}: the schema advertises {property:?} but the parser rejects it"
                ));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&directory);
    assert!(
        problems.is_empty(),
        "MCP schema/parser drift:\n{}",
        problems.join("\n")
    );
}
