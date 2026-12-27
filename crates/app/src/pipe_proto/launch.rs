//! Protocol-v4 `launch_app` request decoding.
//!
//! The canonical wire form rides the existing request envelope
//! (`cmd: ["launch_app"]`, optional `vm`, `target`). The compact contract
//! spelling (`{"version":4,"request":"launch_app","vm":…,"target":…}`) is
//! accepted as an alias and folded into the same [`Request`].

use super::{PROTOCOL_VERSION, Request};

/// Compact v4 spelling of the `launch_app` request.
#[derive(serde::Deserialize)]
struct LaunchAlias {
    version: u32,
    request: String,
    #[serde(default)]
    vm: Option<String>,
    target: String,
}

/// Decodes the compact `launch_app` spelling into the canonical request
/// envelope, or returns `None` when `line` is not that shape.
pub(crate) fn decode_alias(line: &str) -> Option<Request> {
    if !line.contains("\"request\"") {
        return None;
    }
    let alias: LaunchAlias = serde_json::from_str(line).ok()?;
    if alias.version != PROTOCOL_VERSION || alias.request != "launch_app" {
        return None;
    }
    Some(Request {
        v: PROTOCOL_VERSION,
        id: 0,
        cmd: vec![String::from("launch_app")],
        args: Vec::new(),
        json: false,
        yes: false,
        force: false,
        keep_files: false,
        vm: alias.vm,
        options: crate::cli_cmd::CommandOptions::None,
        target: Some(alias.target),
    })
}
