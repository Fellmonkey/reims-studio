//! Per-VM in-process bridge sessions for the GUI.
//!
//! Every running VM gets its own bridge listener on its own persisted port,
//! with its own token, guest-tools payload, previous-token history and live
//! policy handles. The active VM's fields on [`BridgeUiState`] mirror its
//! entry so the dashboard and clipboard loop stay bound to `studio.vm.name`.

use std::path::Path;

use crate::Message;
use crate::Studio;
use crate::state::{BridgeExit, VmBridgeSession};
use iced::Task;

/// Every VM under `vms/` whose pidfile names a live QEMU process, sorted.
pub(crate) fn running_vm_names(root: &Path) -> Vec<String> {
    crate::vm_inventory::boot_vm_candidates_with(root, &reims_platform::qemu_process_is_alive)
        .into_iter()
        .filter(|candidate| candidate.running)
        .map(|candidate| candidate.name)
        .collect()
}

/// Starts (or restarts) one VM's in-process bridge and returns its server
/// task. `active` gates the process-wide drag/IME/clipboard extras that only
/// the dashboard VM can own.
pub(crate) fn start_for_vm(studio: &mut Studio, vm_name: &str, active: bool) -> Task<Message> {
    if studio.bridge.vms.contains_key(vm_name) {
        return Task::none();
    }
    let root = studio.portable_root.clone();
    let port = crate::settings::bridge_port_for(&root, vm_name);
    if active {
        // Keep the wizard form in sync with the bound port so health probes,
        // warnings and the rendered conf agree with the live bridge.
        studio.form.bridge_port = port.to_string();
    }
    let vm_dir = root.join("vms").join(vm_name);
    let (token, _) = crate::bridge::served_bridge_token(&vm_dir, &studio.bridge.token);
    let secret = crate::bridge::install_secret(token.trim());
    let config = crate::read_vm_config(&root, vm_name).ok();
    let guest_tools = if active {
        studio.form.guest_tools
    } else {
        config.as_ref().is_none_or(|config| config.guest_tools)
    };
    let clipboard_policy = if active {
        crate::bridge::current_clipboard_policy(studio)
    } else {
        config.as_ref().map_or_else(
            reims_core::prelude::ClipboardPolicy::default,
            reims_core::contracts::effective_clipboard_policy,
        )
    };
    let dns_config = if active {
        crate::bridge::current_dns_config(studio)
    } else {
        config.as_ref().map_or_else(
            reims_core::contracts::DnsConfig::off,
            reims_core::contracts::effective_dns_config,
        )
    };
    let network_mode = if active {
        studio.form.network_mode
    } else {
        config
            .as_ref()
            .map_or(reims_core::prelude::NetworkMode::Nat, |config| {
                reims_core::contracts::effective_network_config(config).mode
            })
    };
    let pkg_helper = config.as_ref().is_some_and(|config| config.pkg_helper);
    let apps_jobs = reims_guest_bridge::AppsJobService::new();
    let drag_in_relay = reims_guest_bridge::DragInRelay::new();
    let shared_folders = config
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
        .unwrap_or_default();
    let params = crate::bridge::config::BridgeSetupParams {
        root: root.clone(),
        vm_name: vm_name.to_owned(),
        port,
        guest_tools,
        clipboard_policy,
        dns_config,
        network_mode,
        install_secret: Some(secret.clone()),
        drag_token: Some(crate::bridge::host_drag_token(&vm_dir)),
        drag_in: Some(if active {
            drag_in_relay.clone()
        } else {
            reims_guest_bridge::DragInRelay::new()
        }),
        shared_folders,
        prepare_payload: true,
        pkg_helper,
        apps_jobs: Some(apps_jobs),
    };
    let setup = match crate::bridge::config::build(&params) {
        Ok(setup) => setup,
        Err(error) => {
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-bridge-agent-prepare-failed-log", error),
            );
            return Task::none();
        }
    };
    for id in &setup.skipped_folders {
        studio.push_log(studio.locale.tr_args(
            "act-bridge-folder-tools-overlap-log",
            &crate::i18n::make_args([("id", crate::i18n::owned_arg(id.clone()))]),
        ));
    }
    let drag_in = if active {
        // Active-VM process-wide setup: staging dirs and drag-in relay.
        crate::bridge::clipboard_sync::cleanup_clipboard_guest_at_start(
            &root.join("clipboard-guest"),
        );
        crate::bridge::drag_ingress::start(root.clone(), vm_name.to_owned());
        match crate::bridge::drag_in::start(&root, vm_name, &drag_in_relay) {
            Ok(()) => Some(drag_in_relay.clone()),
            Err(error) => {
                studio.push_log(error);
                None
            }
        }
    } else {
        None
    };
    let session = studio.bridge.fresh_session(vm_name);
    crate::apps_registry::staging::cleanup_stale_inbox(
        &crate::vm::share_dir(&root, vm_name),
        crate::bridge::windows::now_unix_ms(),
    );
    let windows_feed = setup.windows_feed.clone();
    let menubar_feed = setup.menubar_feed.clone();
    let guest_tools_handle = setup.config.guest_tools_handle();
    let clipboard_policy_handle = setup.config.clipboard_policy_handle();
    let dns_policy_handle = setup.config.dns_policy_handle();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let stop = std::sync::Arc::new(std::sync::Mutex::new(Some(stop)));
    let entry = VmBridgeSession {
        session: session.clone(),
        stop: std::sync::Arc::clone(&stop),
        healthy: true,
        health_failures: 0,
        health_pending: false,
        served_port: Some(port),
        served_token: Some(token.clone()),
        install_secret: Some((vm_name.to_owned(), secret.clone())),
        guest_tools_handle: Some(guest_tools_handle.clone()),
        clipboard_policy_handle: Some(clipboard_policy_handle.clone()),
        dns_policy_handle: Some(dns_policy_handle.clone()),
        windows_feed: Some(windows_feed),
        menubar_feed: Some(menubar_feed),
        apps_jobs: setup.apps_jobs.clone(),
        drag_in,
    };
    studio.bridge.vms.insert(vm_name.to_owned(), entry);
    if active {
        sync_active_mirror(studio, vm_name);
        studio.bridge.healthy = true;
        studio.bridge.health_failures = 0;
        studio
            .bridge
            .ime_healthy_flag
            .store(true, std::sync::atomic::Ordering::Relaxed);
        studio.push_log(studio.locale.tr("act-bridge-started-log"));
        match crate::bridge::start_ime_hook(studio) {
            Ok(true) => studio.push_log(studio.locale.tr("act-ime-hook-started-log")),
            Ok(false) => {}
            Err(error) => studio.push_log(studio.locale.tr_error("act-ime-hook-failed-log", error)),
        }
    } else {
        studio.push_log(studio.locale.tr("act-bridge-started-log"));
    }
    let config = setup.config;
    Task::perform(
        async move {
            let server = reims_guest_bridge::serve(config);
            tokio::select! {
                result = server => result.map_err(|error| error.to_string()),
                _ = stopped => Ok(()),
            }
        },
        move |result| {
            Message::BridgeExited(BridgeExit {
                session: session.clone(),
                result,
            })
        },
    )
}

/// The `/windows` v2 feed attached to `vm_name`'s running bridge session,
/// when the session exists and was built with a feed.
pub(crate) fn windows_feed(
    studio: &Studio,
    vm_name: &str,
) -> Option<crate::bridge::windows::BridgeWindowsFeed> {
    studio.bridge.vms.get(vm_name)?.windows_feed.clone()
}

/// The `/windows` v2 feed attached to the active VM's bridge session.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by tests and callers that need the active feed handle"
    )
)]
pub(crate) fn active_windows_feed(
    studio: &Studio,
) -> Option<crate::bridge::windows::BridgeWindowsFeed> {
    windows_feed(studio, &studio.vm.name)
}

/// The `/menubar` v1 AX menu bar feed attached to `vm_name`'s running bridge
/// session, when the session exists and was built with a feed.
pub(crate) fn menubar_feed(
    studio: &Studio,
    vm_name: &str,
) -> Option<crate::bridge::menubar::BridgeMenubarFeed> {
    studio.bridge.vms.get(vm_name)?.menubar_feed.clone()
}

/// The `/menubar` v1 AX menu bar feed attached to the active VM's bridge
/// session.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by tests and the upcoming native menu bar presentation"
    )
)]
pub(crate) fn active_menubar_feed(
    studio: &Studio,
) -> Option<crate::bridge::menubar::BridgeMenubarFeed> {
    menubar_feed(studio, &studio.vm.name)
}

/// The app-jobs service attached to `vm_name`'s running bridge session.
/// Each bridge session owns a fresh in-memory service, so a bridge restart
/// starts with empty queues.
pub(crate) fn apps_jobs(
    studio: &Studio,
    vm_name: &str,
) -> Option<reims_guest_bridge::AppsJobService> {
    studio.bridge.vms.get(vm_name)?.apps_jobs.clone()
}

/// The app-jobs service attached to the active VM's bridge session.
pub(crate) fn active_apps_jobs(studio: &Studio) -> Option<reims_guest_bridge::AppsJobService> {
    apps_jobs(studio, &studio.vm.name)
}

/// The drag-in relay wired to `vm_name`'s live bridge session, when its
/// coordinator is installed. Only the active VM starts a coordinator today;
/// other VMs' bridges run a handler-less relay and return `None` here.
pub(crate) fn drag_in_relay(
    studio: &Studio,
    vm_name: &str,
) -> Option<reims_guest_bridge::DragInRelay> {
    studio.bridge.vms.get(vm_name)?.drag_in.clone()
}

/// The drag-in relay wired to the active VM's bridge session.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by the stream engine integration for active VM drag-in"
    )
)]
pub(crate) fn active_drag_in_relay(studio: &Studio) -> Option<reims_guest_bridge::DragInRelay> {
    drag_in_relay(studio, &studio.vm.name)
}

/// Mirrors `vm_name`'s registry entry onto the active dashboard fields.
/// Called only when `vm_name == studio.vm.name`. Moving the mirror to a
/// different session resets the clipboard guards so ids and sequences from
/// the previous bridge never leak into the new one.
pub(crate) fn sync_active_mirror(studio: &mut Studio, vm_name: &str) {
    let switched = studio
        .bridge
        .vms
        .get(vm_name)
        .is_some_and(|entry| entry.session != studio.bridge.session);
    if switched {
        crate::bridge::reset_clipboard_sync_state(studio);
    }
    let Some(entry) = studio.bridge.vms.get(vm_name) else {
        return;
    };
    studio.bridge.session = entry.session.clone();
    studio.bridge.stop = Some(std::sync::Arc::clone(&entry.stop));
    studio.bridge.healthy = entry.healthy;
    studio.bridge.health_failures = entry.health_failures;
    studio.bridge.health_pending = entry.health_pending;
    studio.bridge.served_port = entry.served_port;
    studio.bridge.served_token = entry.served_token.clone();
    studio.bridge.install_secret = entry.install_secret.clone();
    studio.bridge.guest_tools_handle = entry.guest_tools_handle.clone();
    studio.bridge.clipboard_policy_handle = entry.clipboard_policy_handle.clone();
    studio.bridge.dns_policy_handle = entry.dns_policy_handle.clone();
    studio.bridge.served_bootstrap_host = Some(crate::constants::bridge_host(
        if vm_name == studio.vm.name {
            studio.form.network_mode
        } else {
            reims_core::prelude::NetworkMode::Nat
        },
    ));
}

/// Stops one VM's in-process bridge (and only that VM's). Clears the active
/// mirror when the VM is the dashboard's active one.
pub(crate) fn stop_for_vm(studio: &mut Studio, vm_name: &str) {
    if let Some(entry) = studio.bridge.vms.remove(vm_name) {
        let trigger = entry
            .stop
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(stop) = trigger {
            let _ = stop.send(());
        }
        // Queued app jobs belong to the dead bridge session: wake waiters so
        // their staging cleanup runs, and clear any inbox leftovers.
        if let Some(service) = &entry.apps_jobs {
            service.reset();
        }
        crate::apps_registry::staging::cleanup_inbox(&crate::vm::share_dir(
            &studio.portable_root,
            vm_name,
        ));
        studio.apps.forget_vm_jobs(vm_name);
    }
    if vm_name == studio.vm.name {
        clear_active_mirror(studio);
        studio.bridge.network_report = None;
        studio.bridge.guest_activity = None;
        studio.bridge.agent_active = false;
        crate::bridge::reset_bridge_session(studio);
        crate::bridge::disable_ime_hook(studio);
    }
}

fn clear_active_mirror(studio: &mut Studio) {
    studio.bridge.install_secret = None;
    studio.bridge.stop = None;
    studio.bridge.served_port = None;
    studio.bridge.served_bootstrap_host = None;
    studio.bridge.served_token = None;
    studio.bridge.guest_tools_handle = None;
    studio.bridge.clipboard_policy_handle = None;
    studio.bridge.dns_policy_handle = None;
    studio.bridge.healthy = false;
    studio.bridge.health_pending = false;
    studio.bridge.health_failures = 0;
}

/// Stops every in-process bridge (shutdown).
pub(crate) fn stop_all(studio: &mut Studio) {
    let names: Vec<String> = studio.bridge.vms.keys().cloned().collect();
    for name in names {
        stop_for_vm(studio, &name);
    }
    clear_active_mirror(studio);
    studio.bridge.network_report = None;
    studio.bridge.guest_activity = None;
    studio.bridge.agent_active = false;
    crate::bridge::reset_bridge_session(studio);
    crate::bridge::disable_ime_hook(studio);
}

/// Handles one bridge exit: only the VM and session stamped in `exit` are
/// cleared, so a stale exit never tears down another VM's bridge.
pub(crate) fn on_exit(studio: &mut Studio, exit: &BridgeExit) {
    let registered = studio
        .bridge
        .vms
        .get(&exit.session.vm)
        .is_some_and(|entry| entry.session == exit.session);
    let active_mirror = exit.session == studio.bridge.session;
    if !registered && !active_mirror {
        return;
    }
    let vm = if registered {
        exit.session.vm.clone()
    } else {
        studio.vm.name.clone()
    };
    let result = exit.result.clone();
    stop_for_vm(studio, &vm);
    match result {
        Ok(()) => studio.push_log(studio.locale.tr("act-bridge-stopped-log")),
        Err(error) => {
            studio.status = crate::ui::theme::Notice::key_error("act-bridge-failed-status", &error);
            studio.push_log(studio.locale.tr_error("act-bridge-failed-log", error));
        }
    }
}

/// Updates one VM's health counters from a loopback probe.
pub(crate) fn on_health(studio: &mut Studio, vm: &str, healthy: bool, threshold: u32) {
    let active = vm == studio.vm.name;
    let Some(entry) = studio.bridge.vms.get_mut(vm) else {
        return;
    };
    entry.health_pending = false;
    if healthy {
        entry.health_failures = 0;
        entry.healthy = true;
    } else {
        entry.health_failures = entry.health_failures.saturating_add(1);
        if entry.health_failures >= threshold {
            entry.healthy = false;
        }
    }
    if active {
        studio.bridge.health_pending = false;
        studio.bridge.health_failures = entry.health_failures;
        studio.bridge.healthy = entry.healthy;
    }
}

/// Starts bridges for every running VM that does not yet have one and stops
/// bridges whose VM is no longer running. Returns the tasks for new servers.
pub(crate) fn sync_with_running_vms(studio: &mut Studio) -> Vec<Task<Message>> {
    let running = running_vm_names(&studio.portable_root);
    let mut tasks = Vec::new();
    for name in &running {
        if !studio.bridge.vms.contains_key(name) {
            let active = *name == studio.vm.name;
            tasks.push(start_for_vm(studio, name, active));
        }
    }
    let running_set: std::collections::HashSet<&str> = running.iter().map(String::as_str).collect();
    let dead: Vec<String> = studio
        .bridge
        .vms
        .keys()
        .filter(|name| !running_set.contains(name.as_str()))
        // Never tear down the dashboard VM's bridge on a transient pidfile
        // miss while a lifecycle command is in flight.
        .filter(|name| **name != studio.vm.name || !studio.vm.launched)
        .cloned()
        .collect();
    for name in dead {
        if studio.stream.is_active_for(&name) {
            crate::stream_session::shutdown_for(studio, &name);
        }
        stop_for_vm(studio, &name);
    }
    tasks
}

/// Retunes one VM's live bridge policy handles, including a non-active
/// VM whose config is edited over the pipe. Stale handles on a later
/// bridge restart are overwritten from `vm.toml` anyway.
pub(crate) fn retune_vm_handles(
    studio: &Studio,
    vm_name: &str,
    guest_tools: Option<bool>,
    clipboard_policy: Option<reims_core::prelude::ClipboardPolicy>,
    dns_config: Option<reims_core::contracts::DnsConfig>,
) {
    let Some(entry) = studio.bridge.vms.get(vm_name) else {
        return;
    };
    if let (Some(value), Some(handle)) = (guest_tools, &entry.guest_tools_handle) {
        *handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }
    if let (Some(value), Some(handle)) = (clipboard_policy, &entry.clipboard_policy_handle) {
        *handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }
    if let (Some(value), Some(handle)) = (dns_config, &entry.dns_policy_handle) {
        *handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }
}

/// One loopback health probe task for each non-active bridge. The active VM
/// is probed by the existing `BridgeHealth` path so its clipboard loop keeps
/// the same single-flight gate.
pub(crate) fn health_tasks(studio: &mut Studio, periodic: u64) -> Vec<Task<Message>> {
    if !studio.ticks.is_multiple_of(periodic) {
        return Vec::new();
    }
    let mut tasks = Vec::new();
    let entries: Vec<(String, u16)> = studio
        .bridge
        .vms
        .iter_mut()
        .filter(|(name, entry)| **name != studio.vm.name && !entry.health_pending)
        .filter_map(|(name, entry)| {
            entry.health_pending = true;
            entry.served_port.map(|port| (name.clone(), port))
        })
        .collect();
    for (vm, port) in entries {
        tasks.push(bridge_health_task(vm, port));
    }
    tasks
}

fn bridge_health_task(vm: String, port: u16) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                std::net::TcpStream::connect_timeout(
                    &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    std::time::Duration::from_millis(400),
                )
                .is_ok()
            })
            .await
            .unwrap_or(false)
        },
        move |healthy| Message::BridgeVmHealth {
            vm: vm.clone(),
            healthy,
        },
    )
}
