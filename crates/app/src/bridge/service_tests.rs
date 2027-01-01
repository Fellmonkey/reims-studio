//! Tests for the detached per-VM headless bridge daemon's config and locking.

use super::{stop_for_vm, stop_path};
use crate::fsutil::FileLock;
use std::io::{Read, Write};

fn get(port: u16, target: &str, token: Option<&str>) -> String {
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to the bridge");
    let auth = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    stream
        .write_all(format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n{auth}\r\n").as_bytes())
        .expect("request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("response");
    response
}

#[test]
fn daemon_lock_allows_only_one_owner_per_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("vms/demo/bridge-daemon.lock");
    let first = FileLock::try_acquire(&path)
        .expect("first lock")
        .expect("acquired");
    assert!(
        FileLock::try_acquire(&path)
            .expect("second probe")
            .is_none()
    );
    drop(first);
    assert!(FileLock::try_acquire(&path).expect("retry").is_some());
}

#[test]
fn stop_for_vm_marks_the_daemon_to_exit() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let marker = stop_path(root, "demo");
    assert!(!marker.exists());
    stop_for_vm(root, "demo");
    assert!(marker.exists());
}

#[test]
fn two_per_vm_daemons_serve_their_own_tools_and_bootstrap_secrets() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut bridges = Vec::new();
    let mut info = Vec::new();
    for (name, token) in [("alpha", "alpha-token"), ("beta", "beta-token")] {
        let vm_dir = root.join("vms").join(name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("bridge.token"), token).expect("token");
        let secret = crate::bridge::install_secret(token);
        let mut params =
            crate::bridge::config::params_from_config(root, name, 0, Some(secret.clone()));
        params.drag_in = None;
        let setup = crate::bridge::config::build(&params).expect("prepare per-VM payload");
        let bridge = crate::bridge::HeadlessBridge::from_config(setup.config, 0)
            .expect("start daemon bridge");
        info.push((bridge.port(), token.to_owned(), secret));
        bridges.push(bridge);
    }
    let (alpha_port, alpha_token, alpha_secret) = &info[0];
    let (beta_port, beta_token, beta_secret) = &info[1];
    assert_ne!(alpha_port, beta_port);

    assert!(
        get(*alpha_port, "/tools/guest-agent.version", Some(alpha_token))
            .starts_with("HTTP/1.1 200")
    );
    assert!(
        get(*beta_port, "/tools/guest-agent.version", Some(beta_token)).starts_with("HTTP/1.1 200")
    );
    assert!(
        get(*alpha_port, "/tools/guest-agent.version", Some(beta_token))
            .starts_with("HTTP/1.1 401")
    );
    assert!(
        get(*beta_port, "/tools/guest-agent.version", Some(alpha_token))
            .starts_with("HTTP/1.1 401")
    );
    assert!(
        get(
            *alpha_port,
            &format!("/bootstrap?secret={alpha_secret}"),
            None
        )
        .starts_with("HTTP/1.1 200")
    );
    assert!(get(*alpha_port, "/bootstrap", None).starts_with("HTTP/1.1 401"));
    assert!(
        get(
            *beta_port,
            &format!("/bootstrap?secret={beta_secret}"),
            None
        )
        .starts_with("HTTP/1.1 200")
    );
    assert!(get(*beta_port, "/bootstrap", None).starts_with("HTTP/1.1 401"));
    drop(bridges);
}

#[test]
fn retune_updates_a_non_active_vms_live_policy_handles() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let tools = std::sync::Arc::new(std::sync::RwLock::new(true));
    let clipboard = std::sync::Arc::new(std::sync::RwLock::new(
        reims_core::prelude::ClipboardPolicy::default(),
    ));
    let dns = std::sync::Arc::new(std::sync::RwLock::new(
        reims_core::contracts::DnsConfig::off(),
    ));
    studio.bridge.vms.insert(
        String::from("other-vm"),
        crate::state::VmBridgeSession {
            session: crate::state::BridgeSession {
                generation: 1,
                vm: String::from("other-vm"),
            },
            stop: std::sync::Arc::new(std::sync::Mutex::new(None)),
            healthy: true,
            health_failures: 0,
            health_pending: false,
            served_port: Some(8081),
            served_token: None,
            install_secret: None,
            guest_tools_handle: Some(std::sync::Arc::clone(&tools)),
            clipboard_policy_handle: Some(std::sync::Arc::clone(&clipboard)),
            dns_policy_handle: Some(std::sync::Arc::clone(&dns)),
            windows_feed: None,
            menubar_feed: None,
            apps_jobs: None,
            drag_in: None,
        },
    );
    let policy = reims_core::prelude::ClipboardPolicy {
        enabled: false,
        ..reims_core::prelude::ClipboardPolicy::default()
    };
    let dns_config = reims_core::contracts::DnsConfig {
        mode: reims_core::contracts::DnsMode::Doh,
        endpoint: String::from("https://dns.example/dns-query"),
    };
    crate::bridge::sessions::retune_vm_handles(
        &studio,
        "other-vm",
        Some(false),
        Some(policy),
        Some(dns_config.clone()),
    );
    assert!(!*tools.read().expect("tools"));
    assert!(!clipboard.read().expect("clipboard").enabled);
    assert_eq!(dns.read().expect("dns").mode, dns_config.mode);
}

#[test]
fn bridge_config_attaches_a_fresh_apps_jobs_service_and_pkg_helper() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm_dir = root.join("vms").join("demo");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let mut config = reims_core::prelude::VmConfig::new("demo");
    config.pkg_helper = true;
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
    let params = crate::bridge::config::params_from_config(root, "demo", 0, None);
    assert!(params.pkg_helper);
    let setup = crate::bridge::config::build(&params).expect("build config");
    assert!(
        setup.config.apps_jobs.is_some(),
        "the bridge config carries the app-jobs service"
    );
    assert!(setup.apps_jobs.is_some());
    let first = setup.apps_jobs.expect("service");
    assert_eq!(first.pending_jobs(reims_guest_bridge::AppsChannel::User), 0);
    // A second session build gets its own fresh service handle.
    let mut params = crate::bridge::config::params_from_config(root, "demo", 0, None);
    params.prepare_payload = false;
    let second = crate::bridge::config::build(&params)
        .expect("second build")
        .apps_jobs
        .expect("second service");
    first
        .enqueue(
            reims_guest_bridge::AppsChannel::User,
            reims_guest_bridge::AppOp::ShrinkPreflight,
            serde_json::json!({}),
            None,
        )
        .expect("enqueue");
    assert_eq!(
        second.pending_jobs(reims_guest_bridge::AppsChannel::User),
        0,
        "a fresh service per session has empty queues"
    );
    if !crate::vm::missing_guest_binaries().is_empty() {
        return;
    }
    let daemon_conf = std::fs::read_to_string(
        root.join("guest-tools")
            .join("demo")
            .join(crate::vm::DAEMON_CONF_FILE),
    )
    .expect("daemon conf");
    assert!(daemon_conf.contains("pkg_helper=1\n"), "{daemon_conf}");
}

#[test]
fn sessions_expose_the_per_vm_apps_jobs_service() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let service = reims_guest_bridge::AppsJobService::new();
    let (stop, _stopped) = tokio::sync::oneshot::channel();
    let vm = studio.vm.name.clone();
    let session = studio.bridge.fresh_session(&vm);
    studio.bridge.vms.insert(
        vm.clone(),
        crate::state::VmBridgeSession {
            session,
            stop: std::sync::Arc::new(std::sync::Mutex::new(Some(stop))),
            healthy: true,
            health_failures: 0,
            health_pending: false,
            served_port: Some(8080),
            served_token: None,
            install_secret: None,
            guest_tools_handle: None,
            clipboard_policy_handle: None,
            dns_policy_handle: None,
            windows_feed: None,
            menubar_feed: None,
            apps_jobs: Some(service),
            drag_in: None,
        },
    );
    assert!(crate::bridge::sessions::apps_jobs(&studio, &vm).is_some());
    assert!(crate::bridge::sessions::active_apps_jobs(&studio).is_some());
    assert!(crate::bridge::sessions::apps_jobs(&studio, "missing").is_none());
}

#[test]
fn bridge_config_refuses_shared_folder_overlapping_vm_credentials() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let params = crate::bridge::config::BridgeSetupParams {
        root: root.to_path_buf(),
        vm_name: String::from("demo"),
        port: 0,
        guest_tools: true,
        clipboard_policy: reims_core::prelude::ClipboardPolicy::default(),
        dns_config: reims_core::contracts::DnsConfig::off(),
        network_mode: reims_core::prelude::NetworkMode::Nat,
        install_secret: None,
        drag_token: None,
        drag_in: None,
        shared_folders: vec![reims_guest_bridge::SharedFolderMount {
            id: String::from("peer"),
            dir: root.join("vms/other"),
            writable: true,
        }],
        prepare_payload: false,
        pkg_helper: false,
        apps_jobs: None,
    };
    let setup = crate::bridge::config::build(&params).expect("build config");
    assert_eq!(setup.skipped_folders, vec!["peer"]);
    assert!(
        setup
            .config
            .folders()
            .iter()
            .all(|folder| folder.id != "peer"),
        "a DAV mount must never expose another VM's bridge.token"
    );
}

#[test]
fn cli_commands_start_and_stop_the_headless_bridge_daemon() {
    use crate::cli_cmd::{BridgeAction, Flags, bridge_action};
    use serde_json::json;
    let words = |items: &[&str]| {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
    };
    let flags = Flags::default();
    assert_eq!(
        bridge_action(
            &words(&["vm", "start"]),
            &json!({"started": true, "name": "demo"}),
            &flags,
            &[]
        ),
        Some(BridgeAction::Ensure(String::from("demo")))
    );
    assert_eq!(
        bridge_action(
            &words(&["vm", "stop"]),
            &json!({"stopped": true, "name": "demo"}),
            &flags,
            &[]
        ),
        Some(BridgeAction::Stop(String::from("demo")))
    );
    assert_eq!(
        bridge_action(
            &words(&["vm", "start"]),
            &json!({"started": false}),
            &flags,
            &[]
        ),
        None,
        "a refused start must not spawn a daemon"
    );
}
