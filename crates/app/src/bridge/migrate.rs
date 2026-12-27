//! Migration from the host-wide `guest-tools/` payload to per-VM payloads.
//!
//! A pre-existing portable root has one flat `<root>/guest-tools/` directory
//! rendered with a single token and port. Before any per-VM bridge binds, we
//! seed `<root>/guest-tools/<vm>/` for every known VM from that VM's own
//! token and port, keeping `settings.bridge_port` (the port in the flat
//! conf) for the VM that owned the flat token so its installed guest is not
//! stranded. Only then are the flat payload files removed.

use std::path::{Path, PathBuf};

/// The known file names of the flat payload, removed once every VM has been
/// seeded. Per-VM subdirectories are never removed here.
const FLAT_FILES: &[&str] = &[
    "guest-agent",
    "wingeom",
    "overlayd",
    "reims-clip-agent.plist",
    "guest-tools.conf",
    "guest-tools-daemon.conf",
    "install.sh",
    "apply-dns.sh",
    "disable-dns.sh",
    "reims-dns-proxy.plist",
    "guest-agent.version",
];

/// Migrates a flat guest-tools payload idempotently. Returns an error only
/// when staging a VM's payload fails, leaving the flat files in place for a
/// retry on the next boot.
pub(crate) fn migrate_flat_guest_tools(root: &Path) -> Result<(), String> {
    let flat = crate::vm::guest_tools_root(root);
    let conf_path = flat.join("guest-tools.conf");
    let Ok(conf) = std::fs::read_to_string(&conf_path) else {
        return Ok(());
    };
    let names = vm_names(root);
    if names.is_empty() {
        return Ok(());
    }
    let legacy_token = conf
        .lines()
        .find_map(|line| line.trim().strip_prefix("token="))
        .map(str::trim)
        .unwrap_or_default();
    let legacy_port =
        crate::settings::parse_conf_port(&conf).unwrap_or_else(|| crate::bridge_port_in(root));
    let owner = if legacy_token.is_empty() {
        names[0].clone()
    } else {
        names
            .iter()
            .find(|name| vm_knows_token(root, name, legacy_token))
            .cloned()
            .unwrap_or_else(|| names[0].clone())
    };
    // Idempotence: the flat conf may be left behind by an older launcher
    // while every per-VM payload is already current.
    if std::fs::read_to_string(crate::vm::guest_tools_dir(root, &owner).join("guest-tools.conf"))
        .ok()
        .as_deref()
        == Some(conf.as_str())
    {
        return Ok(());
    }
    let reserved = reserved_ports(root, &owner);
    let owner_port = if legacy_port >= 1024 && !reserved.contains(&legacy_port) {
        legacy_port
    } else {
        crate::settings::allocate_bridge_port(root, &owner)
    };
    persist_port(root, &owner, owner_port);
    for name in &names {
        let vm_dir = root.join("vms").join(name);
        let (token, _) = crate::bridge::served_bridge_token(&vm_dir, "");
        let port = if name == &owner {
            owner_port
        } else {
            crate::bridge_port_for(root, name)
        };
        let config = crate::read_vm_config(root, name).ok();
        let clipboard_cap = config.as_ref().map_or_else(
            || {
                reims_core::prelude::ClipboardPolicy::default()
                    .limits
                    .max_text_bytes
            },
            |config| {
                reims_core::contracts::effective_clipboard_policy(config)
                    .limits
                    .max_text_bytes
            },
        );
        let mode = config
            .as_ref()
            .map_or(reims_core::prelude::NetworkMode::Nat, |config| {
                reims_core::contracts::effective_network_config(config).mode
            });
        let guest_tools = config.as_ref().is_none_or(|config| config.guest_tools);
        crate::vm::prepare_guest_agent(
            root,
            name,
            token.trim(),
            &port.to_string(),
            clipboard_cap,
            mode,
            guest_tools,
            config.as_ref().is_some_and(|config| config.pkg_helper),
        )
        .map_err(|error| error.to_string())?;
    }
    for file in FLAT_FILES {
        let _ = std::fs::remove_file(flat.join(file));
    }
    Ok(())
}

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

fn vm_knows_token(root: &Path, name: &str, token: &str) -> bool {
    let vm_dir = root.join("vms").join(name);
    let current = std::fs::read_to_string(vm_dir.join("bridge.token")).unwrap_or_default();
    let last = std::fs::read_to_string(vm_dir.join("bridge.last-token")).unwrap_or_default();
    let previous =
        std::fs::read_to_string(vm_dir.join("bridge.previous-tokens")).unwrap_or_default();
    [current.as_str(), last.as_str()]
        .into_iter()
        .chain(previous.lines())
        .filter_map(crate::bridge::read_bridge_token_text)
        .any(|known| known.eq_ignore_ascii_case(token))
}

fn persist_port(root: &Path, name: &str, port: u16) {
    let path = port_path(root, name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::fsutil::write_atomic_private(&path, port.to_string().as_bytes());
}

fn port_path(root: &Path, name: &str) -> PathBuf {
    crate::settings::bridge_port_file(root, name)
}

/// Ports already claimed by other VMs, QMP and user forwards.
fn reserved_ports(root: &Path, exclude: &str) -> Vec<u16> {
    let mut reserved = Vec::new();
    for name in vm_names(root) {
        if name == exclude {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(port_path(root, &name))
            && let Ok(port) = text.trim().parse::<u16>()
        {
            reserved.push(port);
        }
        reserved.extend(crate::settings::guest_agent_ports_in(root, &name));
        if let Ok(config) = crate::read_vm_config(root, &name) {
            reserved.extend(config.forwards.iter().map(|forward| forward.host_port));
        }
    }
    if let Ok(settings) = reims_core::contracts::load_toml::<reims_core::prelude::Settings>(
        &root.join("settings.toml"),
    ) {
        reserved.push(settings.qmp_port);
    }
    reserved
}

#[cfg(test)]
mod tests {
    #[test]
    fn flat_guest_tools_migration_seeds_every_vm_without_changing_the_owner_port() {
        if crate::vm::GUEST_AGENT_BIN.is_empty() {
            eprintln!("skipping: this build has no embedded macOS guest binaries");
            return;
        }
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        for name in ["alpha", "beta"] {
            std::fs::create_dir_all(root.join("vms").join(name)).expect("vm dir");
        }
        std::fs::write(root.join("vms/beta/bridge.token"), "beta-token").expect("beta token");
        std::fs::write(root.join("vms/alpha/bridge.token"), "alpha-token").expect("alpha token");
        std::fs::create_dir_all(root.join("guest-tools")).expect("flat tools");
        std::fs::write(
            root.join("guest-tools/guest-tools.conf"),
            "port=8080\ntoken=beta-token\n",
        )
        .expect("flat conf");

        super::migrate_flat_guest_tools(root).expect("migrate");
        assert_eq!(crate::settings::bridge_port_for(root, "beta"), 8080);
        assert_ne!(crate::settings::bridge_port_for(root, "alpha"), 8080);
        let beta_conf = std::fs::read_to_string(
            crate::vm::guest_tools_dir(root, "beta").join("guest-tools.conf"),
        )
        .expect("beta conf");
        assert!(beta_conf.contains("port=8080\n"), "{beta_conf}");
        assert!(beta_conf.contains("token=beta-token\n"), "{beta_conf}");
        let alpha_conf = std::fs::read_to_string(
            crate::vm::guest_tools_dir(root, "alpha").join("guest-tools.conf"),
        )
        .expect("alpha conf");
        assert!(alpha_conf.contains("token=alpha-token\n"), "{alpha_conf}");
        assert!(
            !root.join("guest-tools/guest-tools.conf").exists(),
            "the flat conf is removed after seeding per-VM payloads"
        );
    }
}
