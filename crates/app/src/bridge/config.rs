//! Shared construction of one VM's guest-bridge configuration.
//!
//! The GUI in-process bridge, the ephemeral autoinstall bridge and the
//! persistent headless daemon all build their listener from this one
//! function, so per-VM port, token, tools payload, conf history, switch and
//! shared-folder overlap guards cannot drift between them.

use std::path::{Path, PathBuf};

use reims_core::prelude::{ClipboardPolicy, DnsConfig, NetworkMode};

/// Everything the bridge needs to serve one VM.
pub(crate) struct BridgeSetupParams {
    /// Portable root.
    pub root: PathBuf,
    /// VM folder name under `vms/`.
    pub vm_name: String,
    /// Stable loopback port for this VM.
    pub port: u16,
    /// Whether `/bootstrap` and `/tools/...` are served.
    pub guest_tools: bool,
    /// Clipboard policy installed on the running bridge.
    pub clipboard_policy: ClipboardPolicy,
    /// Host-DNS policy installed on the running bridge.
    pub dns_config: DnsConfig,
    /// Network mode used to render the guest conf and scripts.
    pub network_mode: NetworkMode,
    /// `/bootstrap` query secret (`Some` gates the route; `None` opens it).
    pub install_secret: Option<String>,
    /// Host-drag token for `POST /host-drag`.
    pub drag_token: Option<String>,
    /// Live drag-in relay for engine drag events.
    pub drag_in: Option<reims_guest_bridge::DragInRelay>,
    /// Extra named folders from `vm.toml` (`shared_folders`).
    pub shared_folders: Vec<reims_guest_bridge::SharedFolderMount>,
    /// Whether to (re)stage the per-VM guest-tools payload before serving.
    pub prepare_payload: bool,
    /// Whether the root daemon's conf enables the `.pkg` package helper.
    pub pkg_helper: bool,
    /// Fresh app-jobs service for this bridge session, when one is attached.
    pub apps_jobs: Option<reims_guest_bridge::AppsJobService>,
}

/// Built bridge configuration plus the folder ids skipped for overlapping
/// the per-VM tools root, so callers can log them once.
pub(crate) struct BridgeSetup {
    /// Configuration handed to `serve`/`serve_on`.
    pub config: reims_guest_bridge::BridgeConfig,
    /// Shared-folder ids refused because they overlap the tools root.
    pub skipped_folders: Vec<String>,
    /// `/windows` v2 feed attached to `config`, for in-process consumers.
    pub windows_feed: crate::bridge::windows::BridgeWindowsFeed,
    /// `/menubar` v1 AX menu bar feed attached to `config`.
    pub menubar_feed: crate::bridge::menubar::BridgeMenubarFeed,
    /// App-jobs service attached to `config`, for the owning session.
    pub apps_jobs: Option<reims_guest_bridge::AppsJobService>,
}

/// Builds one VM's bridge configuration and stages its guest-tools payload.
///
/// # Errors
///
/// Returns why the VM's token could not be read or the payload could not be
/// staged. A shared-folder overlap is not an error: the folder is skipped and
/// its id returned in [`BridgeSetup::skipped_folders`] for a visible log line.
pub(crate) fn build(params: &BridgeSetupParams) -> Result<BridgeSetup, String> {
    let root = params.root.as_path();
    let vm_name = params.vm_name.as_str();
    let vm_dir = root.join("vms").join(vm_name);
    let (token, previous_tokens) = crate::bridge::served_bridge_token(&vm_dir, "");
    // Every port this VM's installed agent or root daemon may still dial:
    // strictly VM-scoped, never another VM's conf or port.
    let extra_ports = crate::settings::guest_agent_ports_in(root, vm_name);
    let tools_root = crate::vm::guest_tools_root(root);
    let tools_dir = crate::vm::guest_tools_dir(root, vm_name);
    let share_root = root.join("share");
    let share_dir = crate::vm::share_dir(root, vm_name);
    let _ = std::fs::create_dir_all(&share_dir);
    let windows_feed = crate::bridge::windows::BridgeWindowsFeed::new();
    let menubar_feed = crate::bridge::menubar::BridgeMenubarFeed::new();
    let mut config = reims_guest_bridge::BridgeConfig::new(params.port, token.trim(), share_dir)
        .with_tools_dir(tools_dir)
        .with_tools_root(&tools_root)
        .with_guest_tools(params.guest_tools)
        .with_previous_tokens(previous_tokens)
        .with_extra_ports(extra_ports)
        .with_clipboard_policy(params.clipboard_policy)
        .with_dns_policy(params.dns_config.clone())
        .with_dns_resolver(std::sync::Arc::new(
            crate::bridge::dns::HostDnsResolver::new(),
        ))
        .with_drag_token(params.drag_token.clone())
        .with_drag_in(params.drag_in.clone())
        .with_install_secret(params.install_secret.clone())
        .with_windows_feed(Some(windows_feed.handle()))
        .with_menubar_feed(Some(menubar_feed.handle()))
        .with_apps_jobs(params.apps_jobs.clone());
    let mut skipped_folders = Vec::new();
    for folder in &params.shared_folders {
        let dir = &folder.dir;
        if !dir.starts_with(root) {
            continue;
        }
        // A mount overlapping the tools root, the VMs folder or the parent
        // share root would expose sibling VMs' payloads, shares and bearer
        // credentials (`vms/<other>/bridge.token`, `host-drag.token`) via DAV.
        let vms_root = root.join("vms");
        if dir.starts_with(&tools_root)
            || tools_root.starts_with(dir)
            || dir.starts_with(&vms_root)
            || vms_root.starts_with(dir)
            || dir.starts_with(&share_root)
            || share_root.starts_with(dir)
        {
            skipped_folders.push(folder.id.clone());
            continue;
        }
        config = config.with_folder(folder.clone());
    }
    if params.prepare_payload {
        crate::vm::prepare_guest_agent(
            root,
            vm_name,
            token.trim(),
            &params.port.to_string(),
            params.clipboard_policy.limits.max_text_bytes,
            params.network_mode,
            params.guest_tools,
            params.pkg_helper,
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(BridgeSetup {
        config,
        skipped_folders,
        windows_feed,
        menubar_feed,
        apps_jobs: params.apps_jobs.clone(),
    })
}

/// Builds [`BridgeSetupParams`] from a saved VM config (used by the
/// headless autoinstall bridge and the persistent headless daemon).
pub(crate) fn params_from_config(
    root: &Path,
    vm_name: &str,
    port: u16,
    install_secret: Option<String>,
) -> BridgeSetupParams {
    let config = crate::read_vm_config(root, vm_name).ok();
    let clipboard_policy = config.as_ref().map_or_else(
        ClipboardPolicy::default,
        reims_core::contracts::effective_clipboard_policy,
    );
    let dns_config = config
        .as_ref()
        .map_or_else(DnsConfig::off, reims_core::contracts::effective_dns_config);
    let network_mode = config.as_ref().map_or(NetworkMode::Nat, |config| {
        reims_core::contracts::effective_network_config(config).mode
    });
    BridgeSetupParams {
        root: root.to_path_buf(),
        vm_name: vm_name.to_owned(),
        port,
        guest_tools: config.as_ref().is_none_or(|config| config.guest_tools),
        clipboard_policy,
        dns_config,
        network_mode,
        install_secret,
        drag_token: Some(crate::bridge::host_drag_token(
            &root.join("vms").join(vm_name),
        )),
        drag_in: None,
        shared_folders: config
            .as_ref()
            .map(|config| {
                config
                    .shared_folders
                    .iter()
                    .map(|folder| reims_guest_bridge::SharedFolderMount {
                        id: folder.id.clone(),
                        dir: root.join(&folder.path),
                        writable: folder.writable,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        prepare_payload: true,
        pkg_helper: config.as_ref().is_some_and(|config| config.pkg_helper),
        apps_jobs: Some(reims_guest_bridge::AppsJobService::new()),
    }
}
