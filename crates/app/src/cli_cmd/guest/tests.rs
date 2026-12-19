use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reims_core::prelude::{ClipboardPolicy, VmConfig, load_toml};

use super::guest_status_outcome;
use crate::cli_cmd::{Flags, execute};

/// A settings file naming the bridge port the fake listens on.
fn write_settings(root: &Path, port: u16) {
    std::fs::write(
        root.join("settings.toml"),
        format!(
            "schema_version = 1\nchannel = \"master\"\nbridge_port = {port}\nqmp_port = 4444\n"
        ),
    )
    .expect("settings");
}

/// The active VM's `vm.toml` with `policy` stored, plus its folder.
fn write_vm(root: &Path, policy: ClipboardPolicy) -> std::path::PathBuf {
    let directory = root.join("vms").join(reims_engine_mgr::DEFAULT_VM);
    std::fs::create_dir_all(&directory).expect("vm dir");
    let mut config = VmConfig::new(reims_engine_mgr::DEFAULT_VM.to_owned());
    config.set_clipboard_policy(policy);
    let path = directory.join("vm.toml");
    crate::fsutil::write_toml(&path, &config).expect("vm.toml");
    path
}

fn write_token(root: &Path, token: &str) {
    std::fs::write(
        root.join("vms")
            .join(reims_engine_mgr::DEFAULT_VM)
            .join("bridge.token"),
        token,
    )
    .expect("bridge token");
}

/// One fake bridge on a loopback port: the reachability probe's bare
/// connection is ignored, the first HTTP request is answered with `body` on
/// `/network` when it carries the bearer token, and the request lines are
/// returned when the server stops after that answer.
fn fake_bridge(body: String, token: String) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("fake bridge");
    let port = listener.local_addr().expect("address").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let served = Arc::new(AtomicBool::new(false));
    let server_served = Arc::clone(&served);
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // A nonblocking listener can hand back a nonblocking
                    // socket on Windows; the read timeout needs blocking mode.
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream
                        .set_read_timeout(Some(Duration::from_millis(500)))
                        .expect("read timeout");
                    let mut head = String::new();
                    let mut chunk = [0_u8; 1024];
                    loop {
                        match stream.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(read) => {
                                head.push_str(&String::from_utf8_lossy(&chunk[..read]));
                                if head.contains("\r\n\r\n") {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    // The TCP reachability probe connects and closes without
                    // sending a request line.
                    if head.is_empty() {
                        continue;
                    }
                    let line = head.lines().next().unwrap_or_default().to_owned();
                    seen.push(line);
                    let authorized = head
                        .to_ascii_lowercase()
                        .contains(&format!("authorization: bearer {token}").to_ascii_lowercase());
                    let (status, payload): (&str, &str) = if authorized {
                        ("200 OK", &body)
                    } else {
                        ("401 Unauthorized", "")
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                    server_served.store(true, Ordering::Relaxed);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if server_served.load(Ordering::Relaxed) {
                        return seen;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("fake bridge accept failed: {error}"),
            }
        }
    });
    (port, handle)
}

#[test]
fn guest_status_reports_a_current_agent_from_the_fake_bridge() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
    let (port, server) = fake_bridge(
        format!("agent_impl=rust\nagent_version={expected}\nen0=10.0.2.15\n"),
        String::from("secret"),
    );
    write_settings(root, port);
    write_vm(root, ClipboardPolicy::default());
    write_token(root, "secret");

    let outcome = guest_status_outcome(root, reims_engine_mgr::DEFAULT_VM);
    let seen = server.join().expect("fake bridge thread");

    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert_eq!(outcome.data["vm"], reims_engine_mgr::DEFAULT_VM);
    assert_eq!(outcome.data["enabled"], true);
    assert_eq!(outcome.data["expected_version"], expected);
    assert_eq!(outcome.data["installed_version"], expected);
    assert_eq!(outcome.data["agent"], "current");
    assert_eq!(outcome.data["bridge"]["port"], port);
    assert_eq!(outcome.data["bridge"]["reachable"], true);
    assert!(
        seen.iter().any(|line| line.starts_with("GET /network ")),
        "{seen:?}"
    );
}

#[test]
fn guest_status_flags_an_outdated_agent() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let (port, server) = fake_bridge(
        String::from("agent_impl=rust\nagent_version=0.0.1\n"),
        String::from("secret"),
    );
    write_settings(root, port);
    write_vm(root, ClipboardPolicy::default());
    write_token(root, "secret");

    let outcome = guest_status_outcome(root, reims_engine_mgr::DEFAULT_VM);
    let _seen = server.join().expect("fake bridge thread");

    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert_eq!(outcome.data["installed_version"], "0.0.1");
    assert_eq!(outcome.data["agent"], "outdated");
}

#[test]
fn guest_status_without_a_bridge_still_reports_the_switch() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    // Port 1 has no listener: the probe refuses instead of hanging.
    write_settings(root, 1);
    write_vm(
        root,
        ClipboardPolicy {
            enabled: false,
            ..ClipboardPolicy::default()
        },
    );

    let outcome = guest_status_outcome(root, reims_engine_mgr::DEFAULT_VM);

    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert_eq!(outcome.data["enabled"], false);
    assert_eq!(outcome.data["bridge"]["reachable"], false);
    assert!(outcome.data["installed_version"].is_null());
    assert_eq!(outcome.data["agent"], "unknown");
    assert!(
        outcome.human.contains("clipboard sync off"),
        "{}",
        outcome.human
    );
}

#[test]
fn guest_status_without_a_vm_config_fails_with_its_name() {
    let directory = tempfile::tempdir().expect("temp dir");
    let outcome = guest_status_outcome(directory.path(), reims_engine_mgr::DEFAULT_VM);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.data["vm"], reims_engine_mgr::DEFAULT_VM);
    assert!(outcome.data["error"].is_string());
}

#[test]
fn guest_disable_and_enable_persist_the_master_switch() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let path = write_vm(root, ClipboardPolicy::default());
    let flags = Flags::default();
    let guest = |verb: &str| {
        execute(
            root,
            &[String::from("guest"), String::from(verb)],
            &[],
            &flags,
        )
    };

    let stored = |path: &std::path::Path| {
        reims_core::prelude::effective_clipboard_policy(
            &load_toml::<VmConfig>(path).expect("vm.toml"),
        )
    };

    let off = guest("disable");
    assert_eq!(off.code, 0, "{}", off.human);
    assert_eq!(off.data["enabled"], false);
    assert_eq!(off.data["changed"], true);
    assert!(!stored(&path).enabled);

    // Repeating the same state changes nothing.
    let again = guest("disable");
    assert_eq!(again.code, 0, "{}", again.human);
    assert_eq!(again.data["changed"], false);

    let on = guest("enable");
    assert_eq!(on.code, 0, "{}", on.human);
    assert_eq!(on.data["enabled"], true);
    assert!(stored(&path).enabled);
}

#[test]
fn guest_reinstall_without_a_gui_refuses_with_the_reason() {
    let directory = tempfile::tempdir().expect("temp dir");
    let outcome = execute(
        directory.path(),
        &[String::from("guest"), String::from("reinstall")],
        &[],
        &Flags::default(),
    );
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.data["reinstalled"], false);
    assert_eq!(outcome.data["requires_gui"], true);
    assert!(
        outcome.human.contains("needs the running GUI"),
        "{}",
        outcome.human
    );
}

#[test]
fn guest_usage_errors_name_the_subcommands() {
    let directory = tempfile::tempdir().expect("temp dir");
    for words in [
        vec!["guest"],
        vec!["guest", "bogus"],
        vec!["guest", "status", "extra"],
    ] {
        let path: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let outcome = execute(directory.path(), &path, &[], &Flags::default());
        assert_eq!(outcome.code, 2, "{words:?}: {}", outcome.human);
        assert!(
            outcome.human.contains("guest status"),
            "{words:?}: {}",
            outcome.human
        );
    }
}
