//! Per-VM bridge port allocation and guest-agent conf port history.
//!
//! `settings.toml`'s `bridge_port` is the host-wide default (8080), not a
//! shared listener: each VM owns a stable, persisted loopback port in
//! `vms/<name>/bridge.port`. The first (legacy-owner) VM keeps
//! `settings.bridge_port` so installed guests are not stranded by the
//! migration; further VMs receive deterministic collision-free ports that
//! avoid the QMP port, user `forwards` and every other VM's current or
//! legacy bridge ports.

use std::path::{Path, PathBuf};

use reims_core::prelude::{HostOs, Settings as StudioSettings};

/// File holding one VM's stable bridge port (a bare decimal u16).
pub(crate) fn bridge_port_file(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join("bridge.port")
}

/// The bridge port stored in the portable `settings.toml`, used as the
/// default for the first VM and the base for collision avoidance.
pub(crate) fn bridge_port_in(root: &Path) -> u16 {
    reims_core::contracts::load_toml::<StudioSettings>(&root.join("settings.toml")).map_or_else(
        |_| StudioSettings::for_host(HostOs::current()).bridge_port,
        |settings| settings.bridge_port,
    )
}

/// The QMP port stored in `settings.toml`, when readable.
fn qmp_port_in(root: &Path) -> Option<u16> {
    reims_core::contracts::load_toml::<StudioSettings>(&root.join("settings.toml"))
        .ok()
        .map(|settings| settings.qmp_port)
        .filter(|port| *port != 0)
}

/// Reads one VM's persisted bridge port, when valid.
fn persisted_bridge_port(root: &Path, name: &str) -> Option<u16> {
    let text = std::fs::read_to_string(bridge_port_file(root, name)).ok()?;
    text.trim().parse::<u16>().ok().filter(|port| *port != 0)
}

/// Reads every other VM's persisted bridge port, for collision avoidance.
fn other_persisted_ports(root: &Path, name: &str) -> Vec<u16> {
    let Ok(entries) = std::fs::read_dir(root.join("vms")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let other = entry.file_name().to_str()?.to_owned();
            (other != name && reims_core::contracts::is_safe_name(&other))
                .then(|| persisted_bridge_port(root, &other))
                .flatten()
        })
        .collect()
}

/// Host ports reserved by user `forwards` in any registered VM.
fn forwarded_ports(root: &Path) -> Vec<u16> {
    let Ok(entries) = std::fs::read_dir(root.join("vms")) else {
        return Vec::new();
    };
    let mut ports = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !reims_core::contracts::is_safe_name(&name) {
            continue;
        }
        if let Ok(config) = crate::read_vm_config(root, &name) {
            ports.extend(config.forwards.iter().map(|forward| forward.host_port));
        }
    }
    ports
}

/// The `token=` value of a flat conf, when present.
fn conf_token(conf: &str) -> Option<String> {
    conf_value(conf, "token").map(str::to_owned)
}

/// Whether `token` is one of `name`'s known tokens (current or previously
/// served). Used to identify which VM owns a legacy flat `guest-tools/` conf.
fn vm_knows_token(root: &Path, name: &str, token: &str) -> bool {
    let vm_dir = root.join("vms").join(name);
    let current = std::fs::read_to_string(vm_dir.join("bridge.token")).unwrap_or_default();
    let last = std::fs::read_to_string(vm_dir.join("bridge.last-token")).unwrap_or_default();
    let previous =
        std::fs::read_to_string(vm_dir.join("bridge.previous-tokens")).unwrap_or_default();
    let mut known = [current.as_str(), last.as_str()]
        .into_iter()
        .chain(previous.lines())
        .filter_map(crate::bridge::read_bridge_token_text);
    known.any(|known| known.eq_ignore_ascii_case(token))
}

/// VM folders under `vms/`, sorted for deterministic choices.
fn vm_names(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.join("vms")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            (entry.file_type().is_ok_and(|kind| kind.is_dir())
                && reims_core::contracts::is_safe_name(&name))
            .then_some(name)
        })
        .collect();
    names.sort();
    names
}

/// The legacy flat conf, when `name` is the VM that owns it.
///
/// A flat conf's `token=` identifies its owner. When no VM's token matches
/// (e.g. a hand-edited token file), the lexicographically first VM owns it,
/// so exactly one VM keeps `settings.bridge_port` and no two VMs bind 8080.
fn legacy_owner_conf(root: &Path, name: &str) -> Option<String> {
    let conf = std::fs::read_to_string(root.join("guest-tools").join("guest-tools.conf")).ok()?;
    let names = vm_names(root);
    if names.is_empty() {
        return None;
    }
    let token = conf_token(&conf);
    let owner = token
        .as_deref()
        .and_then(|token| {
            names
                .iter()
                .find(|other| vm_knows_token(root, other, token))
        })
        .cloned()
        .unwrap_or_else(|| names[0].clone());
    (owner == name).then_some(conf)
}

/// Deterministic port for `name`: `settings.bridge_port` when this VM owns
/// the legacy flat payload or no VM claims it yet; otherwise the first free
/// port scanning upward, avoiding QMP, forwards, and every other VM's
/// current or legacy agent ports.
pub(crate) fn allocate_bridge_port(root: &Path, name: &str) -> u16 {
    let base = bridge_port_in(root);
    let preferred = legacy_owner_conf(root, name).is_some() || vm_names(root).len() <= 1;
    let mut reserved = other_persisted_ports(root, name);
    reserved.extend(forwarded_ports(root));
    reserved.extend(qmp_port_in(root));
    for other in vm_names(root) {
        if other != name {
            reserved.extend(guest_agent_ports_in(root, &other));
        }
    }
    // A preferred VM keeps the settings port (and its own recorded agent
    // port) — never reserve that port against itself.
    let span = 65535u32 - 1023;
    if preferred && base > 0 && !reserved.contains(&base) {
        return base;
    }
    let start = base.saturating_add(1).max(1024);
    for offset in 0..span {
        let candidate = 1024 + ((u32::from(start) - 1024 + offset) % span);
        let Ok(port) = u16::try_from(candidate) else {
            continue;
        };
        if !reserved.contains(&port) {
            return port;
        }
    }
    base
}

/// The stable loopback bridge port for `name`. Pure (no filesystem writes):
/// a preflight call before VM creation must never create `vms/<name>` and
/// trip the duplicate-VM guard. Once a VM is created, `create_vm` persists
/// this allocation so registration, bridge start, CLI and headless daemon
/// all agree even when `settings.toml` changes later.
pub(crate) fn bridge_port_for(root: &Path, name: &str) -> u16 {
    persisted_bridge_port(root, name).unwrap_or_else(|| allocate_bridge_port(root, name))
}

/// Persists one VM's allocated bridge port (owner-only). Called by
/// `create_vm` after `vms/<name>` has been claimed atomically.
pub(crate) fn persist_bridge_port(root: &Path, name: &str, port: u16) {
    let path = bridge_port_file(root, name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::fsutil::write_atomic_private(&path, port.to_string().as_bytes());
}

/// The `port=` value of a served `guest-tools.conf` (one `key=value`
/// per line), when it parses as a TCP port.
pub(crate) fn parse_conf_port(conf: &str) -> Option<u16> {
    conf_value(conf, "port").and_then(|value| value.parse().ok())
}

/// The `legacy_port=` values of a served `guest-tools.conf`, in file order:
/// the previous agent ports the bridge keeps listening on (and the
/// management guestfwd keeps mapped) until every installed agent and root
/// daemon has migrated to `port=`. Multiple lines are allowed so two
/// consecutive port changes never strand an agent still on the first port.
pub(crate) fn parse_conf_legacy_ports(conf: &str) -> Vec<u16> {
    conf_values(conf, "legacy_port")
        .filter_map(|value| value.parse::<u16>().ok())
        .collect()
}

/// First value of `key=` in a flat conf.
fn conf_value<'a>(conf: &'a str, key: &str) -> Option<&'a str> {
    conf_values(conf, key).next()
}

/// Every value of `key=` in a flat conf, in file order.
fn conf_values<'a>(conf: &'a str, key: &str) -> impl Iterator<Item = &'a str> {
    conf.lines().filter_map(move |line| {
        let (name, value) = line.trim_end_matches('\r').split_once('=')?;
        (name.trim() == key).then(|| value.trim())
    })
}

/// The per-VM conf if one exists, else the legacy flat conf when `name`
/// owns it.
fn per_vm_conf(root: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(crate::vm::guest_tools_dir(root, name).join("guest-tools.conf"))
        .ok()
        .or_else(|| legacy_owner_conf(root, name))
}

/// Whether `name` can own a legacy `share/reims-clip-agent.plist` port:
/// either it owns the flat conf, or the root has only one VM (no conflict).
fn legacy_share_plist_applies(root: &Path, name: &str) -> bool {
    legacy_owner_conf(root, name).is_some() || vm_names(root).len() <= 1
}

/// The bridge port the served guest-tools conf of `name` was last rendered
/// with, when one is there to read.
pub(crate) fn guest_agent_port_in(root: &Path, name: &str) -> Option<u16> {
    if let Some(conf) = per_vm_conf(root, name)
        && let Some(port) = parse_conf_port(&conf)
    {
        return Some(port);
    }
    // Only the legacy owner may still have a `share/` plist rendered with
    // its port; another VM's plist is not served by this VM's bridge.
    if legacy_share_plist_applies(root, name) {
        let plist = std::fs::read_to_string(
            crate::vm::share_dir(root, name).join("reims-clip-agent.plist"),
        )
        .ok()?;
        return parse_guest_agent_port(&plist);
    }
    None
}

/// Every agent port recorded in `name`'s conf (current first, then legacy
/// ports), when one is there to read.
pub(crate) fn guest_agent_ports_in(root: &Path, name: &str) -> Vec<u16> {
    if let Some(conf) = per_vm_conf(root, name) {
        let mut ports = Vec::new();
        if let Some(port) = parse_conf_port(&conf) {
            ports.push(port);
        }
        ports.extend(parse_conf_legacy_ports(&conf));
        if !ports.is_empty() {
            return ports;
        }
    }
    if legacy_share_plist_applies(root, name)
        && let Some(port) =
            std::fs::read_to_string(crate::vm::share_dir(root, name).join("reims-clip-agent.plist"))
                .ok()
                .and_then(|plist| parse_guest_agent_port(&plist))
    {
        return vec![port];
    }
    Vec::new()
}

/// The previous agent ports recorded in `name`'s conf, when one is there to
/// read (the dual-listen/guestfwd grace ports).
pub(crate) fn guest_agent_legacy_ports_in(root: &Path, name: &str) -> Vec<u16> {
    let Some(conf) = per_vm_conf(root, name) else {
        return Vec::new();
    };
    let mut ports = parse_conf_legacy_ports(&conf);
    if ports.is_empty()
        && let Some(port) = parse_conf_port(&conf)
    {
        ports.push(port);
    }
    ports
}

/// Extracts the `REIMS_BRIDGE_PORT` value from a rendered guest
/// plist: the `<string>` element right after the key.
pub(crate) fn parse_guest_agent_port(plist: &str) -> Option<u16> {
    let after_key = plist.split_once("<key>REIMS_BRIDGE_PORT</key>")?.1;
    let start = after_key.find("<string>")? + "<string>".len();
    let rest = &after_key[start..];
    rest[..rest.find("</string>")?].trim().parse().ok()
}

/// The port the installed guest agent for `name` effectively still uses:
/// its conf's port when rendered, else its persisted per-VM port.
pub(crate) fn effective_guest_agent_port(root: &Path, name: &str) -> u16 {
    guest_agent_port_in(root, name).unwrap_or_else(|| bridge_port_for(root, name))
}

/// Whether saving `new_port` strands the installed guest agent on
/// another port: `Some(old)` (the port it keeps using until guest
/// tools are reinstalled) when the save changes the effective port,
/// `None` when they match and no warning is owed.
pub(crate) fn bridge_port_agent_warning(effective_agent_port: u16, new_port: u16) -> Option<u16> {
    (effective_agent_port != new_port).then_some(effective_agent_port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::guest_tools_dir;

    const PLIST_18080: &str = "<plist><dict>\
        <key>REIMS_BRIDGE_PORT</key>\n<string>18080</string>\
        </dict></plist>";

    fn write_settings(root: &Path, bridge_port: u16, qmp_port: u16) {
        std::fs::write(
            root.join("settings.toml"),
            format!(
                "schema_version = 1\nchannel = \"master\"\nbridge_port = {bridge_port}\nqmp_port = {qmp_port}\n"
            ),
        )
        .expect("settings fixture");
    }

    #[test]
    fn guest_plist_port_parses_the_rendered_value() {
        assert_eq!(parse_guest_agent_port(PLIST_18080), Some(18080));
        assert_eq!(parse_guest_agent_port("no key here"), None);
        assert_eq!(
            parse_guest_agent_port("<key>REIMS_BRIDGE_PORT</key><string>nope</string>"),
            None
        );
        assert_eq!(parse_guest_agent_port("<key>REIMS_BRIDGE_PORT</key>"), None);
    }

    #[test]
    fn effective_agent_port_prefers_the_share_plist_over_settings() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_settings(root, 9090, 4444);
        std::fs::create_dir_all(root.join("vms").join("main")).expect("vm dir");
        assert_eq!(guest_agent_port_in(root, "main"), None);
        assert_eq!(effective_guest_agent_port(root, "main"), 9090);

        std::fs::create_dir_all(root.join("share")).expect("share dir");
        std::fs::write(root.join("share/reims-clip-agent.plist"), PLIST_18080)
            .expect("plist fixture");
        assert_eq!(guest_agent_port_in(root, "main"), Some(18080));
        // Once a per-VM conf exists it wins over the legacy share plist.
        std::fs::create_dir_all(guest_tools_dir(root, "main")).expect("tools dir");
        std::fs::write(
            guest_tools_dir(root, "main").join("guest-tools.conf"),
            "port=9090\ntoken=tok\n",
        )
        .expect("conf");
        assert_eq!(guest_agent_port_in(root, "main"), Some(9090));
    }

    /// Two VMs never get the same persisted bridge port, and the legacy
    /// owner keeps `settings.bridge_port` so its installed guest stays valid.
    #[test]
    fn per_vm_bridge_ports_keep_the_legacy_owner_on_settings_port() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_settings(root, 8080, 4444);
        for name in ["alpha", "beta"] {
            std::fs::create_dir_all(root.join("vms").join(name)).expect("vm dir");
        }
        std::fs::create_dir_all(root.join("guest-tools")).expect("flat tools");
        std::fs::write(
            root.join("guest-tools").join("guest-tools.conf"),
            "port=8080\ntoken=beta-token\n",
        )
        .expect("flat conf");
        std::fs::write(root.join("vms/beta/bridge.token"), "beta-token").expect("token");
        assert_eq!(bridge_port_for(root, "beta"), 8080);
        let alpha_port = bridge_port_for(root, "alpha");
        assert_ne!(alpha_port, 8080, "the second VM gets its own port");
        assert_ne!(alpha_port, 4444, "the QMP port is avoided");
        assert_eq!(
            bridge_port_for(root, "alpha"),
            alpha_port,
            "stable across calls"
        );
    }

    /// User `forwards` host ports and another VM's legacy ports are avoided
    /// when allocating a new VM's port.
    #[test]
    fn port_allocation_avoids_forwards_and_other_vm_legacy_ports() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_settings(root, 8080, 4444);
        for name in ["alpha", "beta", "gamma"] {
            std::fs::create_dir_all(root.join("vms").join(name)).expect("vm dir");
        }
        std::fs::write(root.join("vms/beta/bridge.port"), "8080").expect("port");
        let mut alpha = reims_core::contracts::VmConfig::new("alpha");
        alpha.forwards = vec![reims_core::contracts::GuestForward::new(
            reims_core::contracts::ForwardProtocol::Tcp,
            reims_core::contracts::ForwardBind::Loopback,
            8081,
            80,
        )];
        std::fs::write(
            root.join("vms/alpha/vm.toml"),
            toml::to_string(&alpha).expect("forward fixture"),
        )
        .expect("forward");
        std::fs::create_dir_all(guest_tools_dir(root, "beta")).expect("tools");
        std::fs::write(
            guest_tools_dir(root, "beta").join("guest-tools.conf"),
            "port=8080\nlegacy_port=8082\n",
        )
        .expect("conf");
        assert_eq!(bridge_port_for(root, "gamma"), 8083);
    }

    #[test]
    fn bridge_port_allocation_does_not_create_the_vm_folder() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_settings(root, 8080, 4444);
        let port = bridge_port_for(root, "new-vm");
        assert_eq!(port, 8080);
        assert!(
            !root.join("vms/new-vm").exists(),
            "a preflight port lookup must not claim the VM folder before the duplicate-VM guard"
        );
        persist_bridge_port(root, "new-vm", port);
        assert_eq!(bridge_port_for(root, "new-vm"), port);
        assert!(root.join("vms/new-vm/bridge.port").is_file());
    }
}
