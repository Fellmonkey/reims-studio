//! Cross-checks the documented MCP tool list against the implementation.
//!
//! `docs/MCP.md` is the public contract for agent clients, and the tool
//! schema in `tools_schema.rs` is the implementation. They drift silently
//! when a tool is renamed or added: the doc keeps promising a tool that no
//! longer exists, or an implemented tool stays undiscoverable. This test
//! compares the two lists and names both directions of the difference.

use std::collections::BTreeSet;
use std::path::Path;

/// Tool names declared in the MCP schema source: every `"name": "<tool>"`
/// entry whose value is a plain lowercase identifier (parameter objects such
/// as `"name": { ... }` are skipped by the quote requirement).
fn tools_in_source(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("\"name\": \"") else {
            continue;
        };
        let Some(end) = rest.find('"') else {
            continue;
        };
        let name = &rest[..end];
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            names.insert(name.to_owned());
        }
    }
    names
}

/// Tool names documented in the `## Tools` table of `docs/MCP.md`: the
/// backticked first cell of each row.
fn tools_in_doc(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_tools = false;
    for line in text.lines() {
        if line.starts_with("## ") {
            in_tools = line.trim() == "## Tools";
            continue;
        }
        if !in_tools {
            continue;
        }
        let Some(rest) = line.strip_prefix("| `") else {
            continue;
        };
        let Some(end) = rest.find('`') else {
            continue;
        };
        names.insert(rest[..end].to_owned());
    }
    names
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

#[test]
fn mcp_tool_docs_match_the_implementation() {
    let root = reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR"));
    let implemented = tools_in_source(&read(&root.join("crates/app/src/mcp/tools_schema.rs")));
    let documented = tools_in_doc(&read(&root.join("docs/MCP.md")));
    assert!(
        !implemented.is_empty(),
        "no tool names found in the schema source"
    );
    assert!(!documented.is_empty(), "no tool rows found in docs/MCP.md");
    let undocumented: Vec<&String> = implemented.difference(&documented).collect();
    let phantom: Vec<&String> = documented.difference(&implemented).collect();
    assert!(
        undocumented.is_empty() && phantom.is_empty(),
        "MCP tool list drift (update docs/MCP.md and tools_schema.rs together):\n\
         implemented but undocumented: {undocumented:?}\n\
         documented but not implemented: {phantom:?}"
    );
}
