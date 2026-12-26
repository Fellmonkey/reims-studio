//! `guest` commands: the guest agent's status and the dashboard's
//! reinstall / clipboard master switch.
//!
//! `guest reinstall` is a GUI action served over the pipe (the reducer
//! runs the dashboard's own [`crate::Message::ReinstallGuestAgent`]);
//! `guest enable|disable` writes the same `[clipboard] enabled` policy
//! the GUI's master switch writes (and the pipe path runs the GUI
//! message, so a running bridge is retuned too). `guest status` is a
//! pure read: config, bridge port and the agent's last network report.

use std::path::Path;
use std::time::Duration;

use serde_json::json;

use super::{CmdOutcome, Flags, target_vm, vm_config_for};

/// The `guest` subcommands, for usage errors.
const GUEST_USAGE: &str = "\
Usage: reims-studio --cli guest status|reinstall|enable|disable

  guest status     installed/expected agent version, clipboard sync on/off, bridge reachable
  guest reinstall  reinstall the guest agent (running GUI: the dashboard's action)
  guest enable     turn the guest agent's clipboard sync on (the GUI master switch)
  guest disable    turn it off";

/// One `guest ...` command. `sub` is everything after `guest`.
pub(super) fn guest_outcome(
    root: &Path,
    sub: &[String],
    args: &[String],
    flags: &Flags,
) -> CmdOutcome {
    let Some((verb, rest)) = sub.split_first() else {
        return CmdOutcome::usage(format!("guest needs a subcommand\n{GUEST_USAGE}"));
    };
    let verb = verb.as_str();
    if !matches!(verb, "status" | "reinstall" | "enable" | "disable") {
        return CmdOutcome::usage(format!("unknown guest command: {verb}\n{GUEST_USAGE}"));
    }
    if !rest.is_empty() || !args.is_empty() {
        return CmdOutcome::usage(format!("guest {verb} takes no arguments\n{GUEST_USAGE}"));
    }
    match verb {
        "status" => guest_status_outcome(root, target_vm(flags)),
        "reinstall" => guest_reinstall_outcome(),
        "enable" => guest_set_enabled_outcome(root, target_vm(flags), true),
        _ => guest_set_enabled_outcome(root, target_vm(flags), false),
    }
}

/// `guest status`: read-only. The expected version is the one embedded
/// in this launcher; the installed one is what the agent last reported to
/// the bridge, so it stays unknown while the bridge is unreachable.
pub(super) fn guest_status_outcome(root: &Path, name: &str) -> CmdOutcome {
    let config = match vm_config_for(root, name) {
        Ok(config) => config,
        Err(error) => {
            return CmdOutcome::fail_with(json!({ "vm": name, "error": error }), error);
        }
    };
    let policy = reims_core::prelude::effective_clipboard_policy(&config);
    let port = crate::bridge_port_for(root, name);
    let (reachable, report) = bridge_report(root, name, port);
    let installed = report.as_deref().and_then(reported_agent_version);
    let state =
        crate::guest_agent_state(report.as_deref(), crate::vm::GUEST_AGENT_EXPECTED_VERSION);
    let agent = agent_state_name(&state);
    let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
    let mut human = format!(
        "{name}: guest agent {agent}, installed {}, expected {expected}, \
         clipboard sync {}, bridge {} on port {port}",
        installed.as_deref().unwrap_or("(unknown)"),
        if policy.enabled { "on" } else { "off" },
        if reachable {
            "reachable"
        } else {
            "unreachable"
        },
    );
    // A headless daemon serves `/bootstrap` with the same derived secret as
    // the GUI bridge, so a CLI-only VM can install the user agent without
    // opening the launcher window.
    let token = std::fs::read_to_string(root.join("vms").join(name).join("bridge.token"))
        .unwrap_or_default();
    let bootstrap = (reachable && config.guest_tools && !token.trim().is_empty()).then(|| {
        let host = crate::constants::bridge_host(
            reims_core::contracts::effective_network_config(&config).mode,
        );
        format!(
            "curl -fsS http://{host}:{port}/bootstrap?secret={} | sh",
            crate::bridge::install_secret(token.trim())
        )
    });
    if let Some(command) = &bootstrap {
        human.push_str("\n  bootstrap: ");
        human.push_str(command);
    }
    CmdOutcome::ok(
        json!({
            "vm": name,
            "enabled": policy.enabled,
            "expected_version": expected,
            "installed_version": installed,
            "agent": agent,
            "bridge": { "port": port, "reachable": reachable },
            "bootstrap_command": bootstrap,
        }),
        human,
    )
}

/// `guest enable|disable`: the clipboard card's master switch, persisted
/// as `[clipboard] enabled` in `vm.toml` (the policy the guest agent reads
/// back from the bridge).
pub(super) fn guest_set_enabled_outcome(root: &Path, name: &str, enabled: bool) -> CmdOutcome {
    let config = match vm_config_for(root, name) {
        Ok(config) => config,
        Err(error) => {
            return CmdOutcome::fail_with(
                json!({ "vm": name, "enabled": enabled, "error": error }),
                error,
            );
        }
    };
    let before = reims_core::prelude::effective_clipboard_policy(&config).enabled;
    let saved = match crate::vm::apply_vm_update(root, name, |config| {
        let mut policy = reims_core::prelude::effective_clipboard_policy(config);
        policy.enabled = enabled;
        config.set_clipboard_policy(policy);
    }) {
        Ok(config) => config,
        Err(error) => {
            return CmdOutcome::fail_with(
                json!({ "vm": name, "enabled": before, "error": error }),
                error,
            );
        }
    };
    let now = reims_core::prelude::effective_clipboard_policy(&saved).enabled;
    CmdOutcome::ok(
        json!({ "vm": name, "enabled": now, "changed": now != before }),
        format!(
            "Clipboard sync {} for VM {name} (vm.toml).",
            if now { "enabled" } else { "disabled" }
        ),
    )
}

/// `guest reinstall` needs the GUI process: it refreshes the staged agent
/// files and copies the bootstrap command to the host clipboard
/// ([`crate::Message::ReinstallGuestAgent`], an iced task), which a
/// headless `--cli` run cannot do.
pub(super) fn guest_reinstall_outcome() -> CmdOutcome {
    let message = String::from(
        "guest reinstall needs the running GUI: start Reims Studio, then retry \
         (it is the dashboard's Reinstall guest agent action)",
    );
    CmdOutcome::fail_with(
        json!({ "reinstalled": false, "requires_gui": true, "error": message }),
        message,
    )
}

/// The bridge's reachability plus the agent's last network report
/// (`name=value` lines, when one is stored).
///
/// One request answers both: any HTTP response (even a refused status)
/// proves the bridge is serving, while a transport failure proves it is
/// not. The token is read from the VM folder like `start_bridge` does; a
/// missing one still probes (the bridge answers unauthorized, which is
/// reachable).
fn bridge_report(root: &Path, name: &str, port: u16) -> (bool, Option<String>) {
    let token = std::fs::read_to_string(root.join("vms").join(name).join("bridge.token"))
        .unwrap_or_default();
    let agent = crate::http::loopback_agent(Duration::from_secs(2));
    let request = agent
        .get(&format!("http://127.0.0.1:{port}/network"))
        .header("Authorization", format!("Bearer {}", token.trim()));
    match request.call() {
        Ok(mut response) => (
            true,
            response
                .body_mut()
                .read_to_string()
                .ok()
                .filter(|body| !body.trim().is_empty()),
        ),
        Err(ureq::Error::StatusCode(_)) => (true, None),
        Err(_) => (false, None),
    }
}

/// The first non-empty `agent_version` line of a network report.
fn reported_agent_version(report: &str) -> Option<String> {
    report.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        (key.trim() == "agent_version" && !value.is_empty()).then(|| value.to_owned())
    })
}

/// Stable label of a guest-agent state for JSON output.
fn agent_state_name(state: &crate::GuestAgentState) -> &'static str {
    match state {
        crate::GuestAgentState::Unknown => "unknown",
        crate::GuestAgentState::Current => "current",
        crate::GuestAgentState::Outdated { .. } => "outdated",
        crate::GuestAgentState::Legacy => "legacy",
    }
}

#[cfg(test)]
mod tests;
