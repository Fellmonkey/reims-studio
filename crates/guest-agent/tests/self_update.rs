#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! Guest-agent self-update against the real `reims-guest-bridge` server:
//! the bridge serves `guest-tools/guest-agent` and
//! `guest-tools/guest-agent.version` exactly as the launcher prepares
//! them, and the updater swaps a fixture install file through the same
//! download/verify/rename path it uses for `std::env::current_exe()` in
//! production.
//!
//! What only macOS CI can confirm (the pasteboard and launchd are real
//! there): the LaunchAgent's `KeepAlive` restarts the agent after the
//! self-update exit, and `NSPasteboard` survives the swap untouched. The
//! tests here pin the platform-free protocol: version comparison, the
//! bounded + hash-verified download, the single atomic swap, the loop
//! guard and the quiet-point deferral.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use reims_guest_agent::BridgeClient;
use reims_guest_agent::update::{
    AGENT_BINARY_NAME, CONF_NAME, PLIST_NAME, UpdateOutcome, Updater, VERSION_MANIFEST_NAME,
    sha256_hex,
};
use reims_guest_bridge::{BridgeConfig, BridgeError, serve_on};

struct Fixture {
    _root: tempfile::TempDir,
    address: SocketAddr,
    share: PathBuf,
    tools: PathBuf,
    state_dir: PathBuf,
    install: PathBuf,
    server: tokio::task::JoinHandle<Result<(), BridgeError>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// The bytes the fixture install starts with: something that must survive
/// every failed or deferred attempt.
const OLD_AGENT: &[u8] = b"old-agent-bytes";

async fn fixture() -> Fixture {
    fixture_with_guest_tools(true).await
}

async fn fixture_with_guest_tools(guest_tools: bool) -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let share = root.path().join("share");
    let tools = root.path().join("guest-tools");
    let state_dir = root.path().join("state");
    let install = root.path().join("install").join(AGENT_BINARY_NAME);
    std::fs::create_dir_all(&share).expect("share dir");
    std::fs::create_dir_all(&tools).expect("tools dir");
    std::fs::create_dir_all(&state_dir).expect("state dir");
    std::fs::create_dir_all(install.parent().expect("install parent")).expect("install dir");
    std::fs::write(&install, OLD_AGENT).expect("old binary");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = BridgeConfig::new(0, "secret", share.clone())
        .with_tools_dir(tools.clone())
        .with_guest_tools(guest_tools);
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _root: root,
        address,
        share,
        tools,
        state_dir,
        install,
        server,
    }
}

impl Fixture {
    fn updater(&self, current_version: &str) -> Updater {
        Updater::new(
            BridgeClient::loopback(self.address, "secret"),
            &self.state_dir,
            &self.install,
            current_version,
        )
    }

    /// Serves `bytes` as the agent binary the bridge hands out.
    fn serve_binary(&self, bytes: &[u8]) {
        std::fs::write(self.tools.join(AGENT_BINARY_NAME), bytes).expect("serve binary");
    }

    fn serve_manifest(&self, text: &str) {
        std::fs::write(self.tools.join(VERSION_MANIFEST_NAME), text).expect("serve manifest");
    }

    /// Serves one covered tool file beside the agent.
    fn serve_tool(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.tools.join(name), bytes).expect("serve tool");
    }

    fn installed(&self) -> Vec<u8> {
        std::fs::read(&self.install).expect("installed binary")
    }

    fn guard(&self) -> String {
        std::fs::read_to_string(self.state_dir.join("update-guard")).expect("guard file")
    }

    fn last_result(&self) -> String {
        std::fs::read_to_string(self.state_dir.join("update-last-result")).expect("last result")
    }

    /// Temp files the updater may leave beside the installed binary.
    fn install_leftovers(&self) -> Vec<String> {
        std::fs::read_dir(self.install.parent().expect("install parent"))
            .expect("install dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".update-"))
            .collect()
    }
}

fn manifest(version: &str, bytes: &[u8]) -> String {
    format!(
        "version={version}\nsize={}\nsha256={}\n",
        bytes.len(),
        sha256_hex(bytes)
    )
}

#[tokio::test]
async fn newer_version_swaps_once_then_backs_off() {
    let fixture = fixture().await;
    let new_agent: &[u8] = b"new-agent-bytes";
    fixture.serve_binary(new_agent);
    fixture.serve_manifest(&manifest("0.6.4", new_agent));
    let updater = fixture.updater("0.6.3");

    let outcome = updater.check().await;
    assert_eq!(
        outcome,
        UpdateOutcome::Updated {
            from: String::from("0.6.3"),
            to: String::from("0.6.4"),
        }
    );
    assert_eq!(fixture.installed(), new_agent);
    assert!(fixture.install_leftovers().is_empty(), "temp renamed away");
    assert!(fixture.guard().contains("version=0.6.4"));
    assert!(
        fixture.last_result().contains("updated"),
        "{}",
        fixture.last_result()
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&fixture.install)
            .expect("installed metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755, "installed agent stays executable");
    }

    // The same process sees the installed bytes already matching: nothing
    // to swap again.
    assert_eq!(
        updater.check().await,
        UpdateOutcome::UpToDate {
            served: String::from("0.6.4"),
        }
    );
    // A restarted agent at the installed version sees matching bytes.
    assert_eq!(
        fixture.updater("0.6.4").check().await,
        UpdateOutcome::UpToDate {
            served: String::from("0.6.4")
        }
    );
    // If the swap did not stick (the file differs again), the guard backs
    // off instead of swapping in a loop.
    std::fs::write(&fixture.install, OLD_AGENT).expect("tamper install");
    let outcome = updater.check().await;
    let UpdateOutcome::BackedOff {
        served,
        retry_after_secs,
    } = outcome
    else {
        panic!("expected BackedOff, got {outcome:?}");
    };
    assert_eq!(served, "0.6.4");
    assert!(retry_after_secs > 0);
}

#[tokio::test]
async fn an_older_version_is_ignored_without_a_download() {
    let fixture = fixture().await;
    // No agent binary is served at all: an attempted download would fail
    // loudly instead of reading UpToDate.
    fixture.serve_manifest(&manifest("0.6.2", b"whatever"));
    assert_eq!(
        fixture.updater("0.6.3").check().await,
        UpdateOutcome::UpToDate {
            served: String::from("0.6.2")
        }
    );
    assert_eq!(fixture.installed(), OLD_AGENT);
    assert!(
        !fixture.state_dir.join("update-guard").exists(),
        "ignored versions do not enter the backoff guard"
    );
}

/// A rebuilt agent keeps its crate version, so the manifest hash is the
/// only staleness signal: the same version with matching bytes is a no-op,
/// and with different bytes it repairs the installed agent.
#[tokio::test]
async fn the_same_version_repairs_only_a_different_hash() {
    let fixture = fixture().await;
    fixture.serve_manifest(&manifest("0.6.3", OLD_AGENT));
    assert_eq!(
        fixture.updater("0.6.3").check().await,
        UpdateOutcome::UpToDate {
            served: String::from("0.6.3")
        }
    );

    let rebuilt: &[u8] = b"rebuilt-agent-bytes";
    fixture.serve_binary(rebuilt);
    fixture.serve_manifest(&manifest("0.6.3", rebuilt));
    assert_eq!(
        fixture.updater("0.6.3").check().await,
        UpdateOutcome::Updated {
            from: String::from("0.6.3"),
            to: String::from("0.6.3"),
        }
    );
    assert_eq!(fixture.installed(), rebuilt);
}

#[tokio::test]
async fn failed_download_keeps_the_old_binary_and_backs_off() {
    let tampered_fixture = fixture().await;
    // The manifest describes the intended bytes, the bridge serves
    // tampered bytes of the same length: only the hash can catch it.
    let expected: &[u8] = b"expected-agent";
    let tampered: &[u8] = b"tampered-agent";
    assert_eq!(expected.len(), tampered.len());
    tampered_fixture.serve_binary(tampered);
    tampered_fixture.serve_manifest(&manifest("0.6.4", expected));
    let updater = tampered_fixture.updater("0.6.3");

    let outcome = updater.check().await;
    let UpdateOutcome::Failed { served, detail } = outcome else {
        panic!("expected Failed, got {outcome:?}");
    };
    assert_eq!(served, "0.6.4");
    assert!(detail.contains("sha256"), "{detail}");
    assert_eq!(tampered_fixture.installed(), OLD_AGENT, "old binary kept");
    assert!(
        tampered_fixture.install_leftovers().is_empty(),
        "temp removed"
    );
    assert!(
        tampered_fixture.guard().contains("attempts=1"),
        "{}",
        tampered_fixture.guard()
    );
    assert!(
        tampered_fixture.last_result().contains("failed"),
        "{}",
        tampered_fixture.last_result()
    );

    // The next check in this process backs off instead of retrying.
    assert!(matches!(
        updater.check().await,
        UpdateOutcome::BackedOff { .. }
    ));
    assert_eq!(tampered_fixture.installed(), OLD_AGENT);

    // A partial body (shorter than the manifest size) is refused too.
    let partial = fixture().await;
    partial.serve_binary(b"short");
    partial.serve_manifest(&format!(
        "version=0.6.4\nsize=100\nsha256={}\n",
        "0".repeat(64)
    ));
    let outcome = partial.updater("0.6.3").check().await;
    let UpdateOutcome::Failed { detail, .. } = outcome else {
        panic!("expected Failed, got {outcome:?}");
    };
    assert!(detail.contains("size mismatch"), "{detail}");
    assert_eq!(partial.installed(), OLD_AGENT);
    assert!(partial.install_leftovers().is_empty());

    // A body larger than the manifest size is cancelled at the bound and
    // never renamed in either.
    let oversized = fixture().await;
    oversized.serve_binary(&[9_u8; 100]);
    oversized.serve_manifest(&format!(
        "version=0.6.4\nsize=4\nsha256={}\n",
        "0".repeat(64)
    ));
    let outcome = oversized.updater("0.6.3").check().await;
    assert!(
        matches!(outcome, UpdateOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(oversized.installed(), OLD_AGENT);
    assert!(oversized.install_leftovers().is_empty());
}

#[tokio::test]
async fn busy_paste_or_transfer_defers_then_updates_when_quiet() {
    let fixture = fixture().await;
    let new_agent: &[u8] = b"new-agent-bytes";
    fixture.serve_binary(new_agent);
    fixture.serve_manifest(&manifest("0.6.4", new_agent));
    let updater = fixture.updater("0.6.3");

    std::fs::create_dir_all(fixture.state_dir.join("paste-snap")).expect("paste snap");
    assert_eq!(
        updater.check().await,
        UpdateOutcome::Deferred {
            served: String::from("0.6.4"),
            reason: "paste",
        }
    );
    assert_eq!(fixture.installed(), OLD_AGENT);
    assert!(
        !fixture.state_dir.join("update-guard").exists(),
        "a busy point is not a failed attempt"
    );

    std::fs::remove_dir_all(fixture.state_dir.join("paste-snap")).expect("remove paste snap");
    std::fs::write(
        fixture.state_dir.join("overlay-state.json"),
        r#"{"transfer":{"kind":"files"}}"#,
    )
    .expect("busy overlay");
    assert_eq!(
        updater.check().await,
        UpdateOutcome::Deferred {
            served: String::from("0.6.4"),
            reason: "transfer",
        }
    );
    assert_eq!(fixture.installed(), OLD_AGENT);

    std::fs::write(
        fixture.state_dir.join("overlay-state.json"),
        r#"{"transfer":null}"#,
    )
    .expect("idle overlay");
    assert!(matches!(
        updater.check().await,
        UpdateOutcome::Updated { .. }
    ));
    assert_eq!(fixture.installed(), new_agent);
}

#[tokio::test]
async fn absent_or_malformed_manifest_never_touches_the_binary() {
    let fixture = fixture().await;
    let updater = fixture.updater("0.6.3");
    assert_eq!(updater.check().await, UpdateOutcome::NoManifest);

    fixture.serve_manifest("version=0.6.4\nsize=oops\n");
    assert!(matches!(
        updater.check().await,
        UpdateOutcome::Unavailable { .. }
    ));
    assert_eq!(fixture.installed(), OLD_AGENT);
    assert!(!fixture.state_dir.join("update-guard").exists());
    assert!(fixture.install_leftovers().is_empty());
}

/// A manifest planted in the guest-writable share is never read: the
/// updater only fetches `/tools/...`, so the poisoned share copy cannot
/// steer the install.
#[tokio::test]
async fn a_share_sourced_manifest_is_never_read() {
    let fixture = fixture().await;
    let new_agent: &[u8] = b"new-agent-bytes";
    fixture.serve_binary(new_agent);
    fixture.serve_manifest(&manifest("0.6.4", new_agent));
    // A "newer" manifest in the share names bytes nobody serves.
    std::fs::write(
        fixture.share.join(VERSION_MANIFEST_NAME),
        format!("version=9.9.9\nsize=1\nsha256={}\n", "0".repeat(64)),
    )
    .expect("poisoned share manifest");
    let outcome = fixture.updater("0.6.3").check().await;
    assert_eq!(
        outcome,
        UpdateOutcome::Updated {
            from: String::from("0.6.3"),
            to: String::from("0.6.4"),
        },
        "the tools manifest, never the share one, decides"
    );
    assert_eq!(fixture.installed(), new_agent);
}

/// The off signal has two spellings and both leave the install untouched:
/// `enabled=false` in the local conf, and a `403` from the tools route.
#[tokio::test]
async fn guest_tools_off_is_honored_without_touching_the_install() {
    let fixture = fixture().await;
    let new_agent: &[u8] = b"new-agent-bytes";
    fixture.serve_binary(new_agent);
    fixture.serve_manifest(&manifest("0.6.4", new_agent));
    std::fs::write(fixture.state_dir.join(CONF_NAME), "enabled=false\n").expect("conf");
    assert_eq!(
        fixture.updater("0.6.3").check().await,
        UpdateOutcome::Disabled { reason: "conf" }
    );
    assert_eq!(fixture.installed(), OLD_AGENT, "nothing is uninstalled");

    let served_off = fixture_with_guest_tools(false).await;
    served_off.serve_binary(new_agent);
    served_off.serve_manifest(&manifest("0.6.4", new_agent));
    assert_eq!(
        served_off.updater("0.6.3").check().await,
        UpdateOutcome::Disabled { reason: "served" }
    );
    assert_eq!(served_off.installed(), OLD_AGENT);
}

/// A conf-only change at the same agent version reconciles the conf (the
/// agent reads the new port on its next launch) and reconciles the static
/// LaunchAgent into the user's home with its launchd-required mode.
#[tokio::test]
async fn the_served_conf_and_plist_are_reconciled_at_the_same_version() {
    let fixture = fixture().await;
    let conf = b"host=10.0.2.2\nport=9090\ntoken=secret\nenabled=true\n";
    let plist = b"<?xml version=\"1.0\"?><plist><dict><key>ProgramArguments</key>\
                  <array><string>/usr/local/bin/guest-agent</string></array></dict></plist>";
    fixture.serve_tool(CONF_NAME, conf);
    fixture.serve_tool(PLIST_NAME, plist);
    let files = format!(
        "file={CONF_NAME} size={} sha256={}\nfile={PLIST_NAME} size={} sha256={}\n",
        conf.len(),
        sha256_hex(conf),
        plist.len(),
        sha256_hex(plist)
    );
    fixture.serve_manifest(&format!(
        "version=0.6.3\nsize={}\nsha256={}\n{files}",
        OLD_AGENT.len(),
        sha256_hex(OLD_AGENT)
    ));
    let home = fixture._root.path().join("home");
    let updater = fixture.updater("0.6.3").with_home_dir(&home);
    assert!(
        matches!(updater.check().await, UpdateOutcome::Updated { .. }),
        "a conf change restarts the agent"
    );
    assert_eq!(
        fixture.installed(),
        OLD_AGENT,
        "same version keeps the agent"
    );
    let installed = std::fs::read_to_string(fixture.state_dir.join(CONF_NAME)).expect("conf");
    assert!(installed.contains("port=9090"), "{installed}");
    let installed_plist = home.join("Library/LaunchAgents").join(PLIST_NAME);
    let expected = reims_guest_agent::update::rewrite_plist_binary(
        std::str::from_utf8(plist).expect("plist utf8"),
        &home,
    )
    .expect("placeholder rewritten");
    assert_eq!(
        std::fs::read_to_string(&installed_plist).expect("plist"),
        expected,
        "the plist landed in the user's LaunchAgents with the real binary path"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&installed_plist)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o644,
            "launchd refuses a group/world-writable plist"
        );
    }
}

#[tokio::test]
async fn watch_requests_shutdown_after_a_staged_update() {
    let fixture = fixture().await;
    let new_agent: &[u8] = b"new-agent-bytes";
    fixture.serve_binary(new_agent);
    fixture.serve_manifest(&manifest("0.6.4", new_agent));
    let updater = fixture
        .updater("0.6.3")
        .with_check_interval(Duration::from_millis(10));
    let shutdown = reims_guest_agent::ShutdownHandle::default();
    tokio::time::timeout(Duration::from_secs(10), updater.watch(shutdown.clone()))
        .await
        .expect("watch returns after the staged update");
    assert!(
        shutdown.is_requested(),
        "the agent loop must be asked to restart"
    );
    assert_eq!(fixture.installed(), new_agent);
}
