//! Daemon tests: the whole reconcile pass over a recording host and a fake
//! (or real-bridge) transport, so the macOS logic is exercised on every
//! host without launchd or a real console.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::update::{
    AGENT_BINARY_NAME, AgentManifest, CONF_NAME, DAEMON_CONF_NAME, ManifestFile, PLIST_NAME,
    VERSION_MANIFEST_NAME, sha256_hex,
};

use super::{
    BridgeTransport, DaemonConfig, DaemonHost, DaemonOutcome, DaemonPaths, DaemonTiming, Fetched,
    ToolsDaemon, ToolsTransport, USER_LABEL,
};

/// A host that records every command and sleeps nothing.
#[derive(Default)]
struct FakeHost {
    responses: HashMap<String, String>,
    commands: Vec<String>,
    chowns: Vec<(PathBuf, u32, u32)>,
    sleeps: Vec<Duration>,
    fail: Option<String>,
}

impl FakeHost {
    fn responding(pairs: &[(&str, &str)]) -> Self {
        Self {
            responses: pairs
                .iter()
                .map(|(command, output)| ((*command).to_owned(), (*output).to_owned()))
                .collect(),
            ..Self::default()
        }
    }

    fn bootstrap_count(&self) -> usize {
        self.commands
            .iter()
            .filter(|command| command.contains("launchctl bootstrap"))
            .count()
    }

    fn bootout_count(&self) -> usize {
        self.commands
            .iter()
            .filter(|command| command.contains("launchctl bootout"))
            .count()
    }
}

impl DaemonHost for FakeHost {
    fn run(&mut self, program: &str, args: &[&str]) -> Result<String, String> {
        let command = format!("{program} {}", args.join(" "));
        self.commands.push(command.clone());
        if let Some(failure) = self.fail.take() {
            return Err(failure);
        }
        Ok(self.responses.get(&command).cloned().unwrap_or_default())
    }

    fn create_dir(&mut self, path: &Path, uid: u32, gid: u32) -> Result<(), String> {
        std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
        self.chowns.push((path.to_path_buf(), uid, gid));
        Ok(())
    }

    fn set_mode(&mut self, path: &Path, mode: u32) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .map_err(|error| error.to_string())
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Ok(())
        }
    }

    fn chown(&mut self, path: &Path, uid: u32, gid: u32) -> Result<(), String> {
        self.chowns.push((path.to_path_buf(), uid, gid));
        Ok(())
    }

    fn sleep(&mut self, duration: Duration) {
        self.sleeps.push(duration);
    }
}

/// A transport over an in-memory payload.
struct FakeTransport {
    manifest: Result<Fetched, String>,
    files: HashMap<String, Vec<u8>>,
    downloads: Vec<String>,
    manifest_calls: u32,
    root_poll_calls: u32,
    root_results: Vec<Vec<u8>>,
}

impl FakeTransport {
    fn serving(files: &[(&str, &[u8])]) -> Self {
        Self {
            manifest: Err(String::from("no manifest configured")),
            files: files
                .iter()
                .map(|(name, bytes)| ((*name).to_owned(), (*bytes).to_vec()))
                .collect(),
            downloads: Vec::new(),
            manifest_calls: 0,
            root_poll_calls: 0,
            root_results: Vec::new(),
        }
    }

    fn with_manifest(mut self, manifest: AgentManifest) -> Self {
        self.manifest = Ok(Fetched::Manifest(manifest));
        self
    }
}

impl ToolsTransport for FakeTransport {
    fn manifest(&mut self) -> Result<Fetched, String> {
        self.manifest_calls += 1;
        self.manifest.clone()
    }

    /// Deliberately unverified: the fake can misbehave like a compromised
    /// route, so the daemon's own size/hash re-check is what the tests
    /// exercise (the real transport verifies too).
    fn download(
        &mut self,
        name: &str,
        dest: &Path,
        _size: u64,
        _sha256: [u8; 32],
    ) -> Result<(), String> {
        self.downloads.push(name.to_owned());
        let bytes = self
            .files
            .get(name)
            .ok_or_else(|| format!("{name} not served"))?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(dest, bytes).map_err(|error| error.to_string())
    }

    fn poll_root_job(&mut self, _wait_secs: u64) -> Result<Option<Vec<u8>>, String> {
        self.root_poll_calls += 1;
        Ok(None)
    }

    fn post_root_result(&mut self, body: &[u8]) -> Result<crate::bridge::AppResultStatus, String> {
        self.root_results.push(body.to_vec());
        Ok(crate::bridge::AppResultStatus::Accepted)
    }
}

fn paths(root: &Path) -> DaemonPaths {
    DaemonPaths {
        conf: root.join("root-conf").join("guest-tools.conf"),
        install_root: root.join("root-tools"),
        min_uid: 500,
    }
}

fn timing() -> DaemonTiming {
    DaemonTiming {
        poll: Duration::from_secs(30),
        retry_base: Duration::from_secs(5),
        retry_max: Duration::from_secs(60),
        wait_attempts: 2,
        wait_delay: Duration::from_millis(1),
    }
}

fn config(root: &Path) -> DaemonConfig {
    DaemonConfig {
        paths: paths(root),
        timing: timing(),
    }
}

/// Writes the root conf with every key the daemon needs, root-only on Unix
/// (the daemon refuses a group/world-readable token file).
fn write_conf(root: &Path, port: u16, enabled: bool) {
    let conf = config(root).paths.conf;
    std::fs::create_dir_all(conf.parent().expect("conf parent")).expect("conf dir");
    std::fs::write(
        &conf,
        format!("host=127.0.0.1\nport={port}\ntoken=secret\nenabled={enabled}\nmin_uid=500\n"),
    )
    .expect("conf");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o600))
            .expect("root-only conf");
    }
}

/// The console-user answers a real macOS would give, with `home` as the
/// account's home (a fixture directory that really exists).
fn host_with_user(home: &Path) -> FakeHost {
    FakeHost::responding(&[
        ("/usr/bin/stat -f %u /dev/console", "501\n"),
        (
            "/usr/bin/dscl . -search /Users UniqueID 501",
            "tester\tUniqueID\t501\n",
        ),
        (
            "/usr/bin/dscl . -read /Users/tester NFSHomeDirectory",
            &format!("NFSHomeDirectory: {}\n", home.display()),
        ),
        ("/usr/bin/id -g tester", "20\n"),
    ])
}

fn manifest(agent: &[u8], files: &[(&str, &[u8])]) -> AgentManifest {
    AgentManifest {
        version: String::from("0.6.4"),
        size: agent.len() as u64,
        sha256: Some(hash(agent)),
        files: files
            .iter()
            .map(|(name, bytes)| ManifestFile {
                name: (*name).to_owned(),
                size: bytes.len() as u64,
                sha256: hash(bytes),
            })
            .collect(),
    }
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(bytes);
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

#[test]
fn daemon_resolves_the_console_user_and_bootstraps_once() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf(root.path(), 8080, true);
    std::fs::create_dir_all(root.path().join("root-tools")).expect("root tools");
    std::fs::write(
        root.path().join("root-tools").join(AGENT_BINARY_NAME),
        b"agent-v1",
    )
    .expect("daemon binary");
    let plist = b"<?xml version=\"1.0\"?><plist><dict><key>ProgramArguments</key>\
                  <array><string>/usr/local/bin/guest-agent</string>\
                  <string>--agent</string></array></dict></plist>";
    let user_conf = b"host=127.0.0.1\nport=8080\ntoken=secret\nenabled=true\n";
    let served = manifest(b"agent-v1", &[(PLIST_NAME, plist), (CONF_NAME, user_conf)]);
    let transport = FakeTransport::serving(&[
        (AGENT_BINARY_NAME, b"agent-v1"),
        (PLIST_NAME, plist),
        (CONF_NAME, user_conf),
    ])
    .with_manifest(served);
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));

    let outcome = daemon.run_once();
    assert_eq!(outcome, DaemonOutcome::Bootstrapped { uid: 501 });
    assert_eq!(
        std::fs::read(home.join(".local/share/reims").join(AGENT_BINARY_NAME)).expect("agent"),
        b"agent-v1"
    );
    let installed_plist =
        std::fs::read_to_string(home.join("Library/LaunchAgents").join(PLIST_NAME))
            .expect("installed plist");
    let expected_binary = home
        .join(".local/share/reims")
        .join(AGENT_BINARY_NAME)
        .to_string_lossy()
        .replace('\\', "/");
    assert!(
        installed_plist.contains(&format!("<string>{expected_binary}</string>")),
        "the placeholder is rewritten to the real path: {installed_plist}"
    );
    assert!(!installed_plist.contains("/usr/local/bin/guest-agent"));
    assert_eq!(daemon.host.bootstrap_count(), 1);
    assert_eq!(daemon.host.bootout_count(), 1);
    assert!(
        daemon
            .host
            .commands
            .iter()
            .any(|command| command.contains(&format!("gui/501/{USER_LABEL}"))),
        "the bootstrap targets the console user's gui domain: {:?}",
        daemon.host.commands
    );
    assert!(
        daemon
            .host
            .chowns
            .iter()
            .any(|(_, uid, gid)| (*uid, *gid) == (501, 20)),
        "installed files are owned by the console user"
    );

    // A second, unchanged pass runs no launchctl at all.
    let outcome = daemon.run_once();
    assert_eq!(outcome, DaemonOutcome::UpToDate { uid: 501 });
    assert_eq!(daemon.host.bootstrap_count(), 1);
    assert_eq!(daemon.host.bootout_count(), 1);
}

#[test]
fn daemon_backs_off_after_a_failed_install() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf(root.path(), 8080, true);
    // No token in the conf: the pass fails before touching anything.
    let conf = config(root.path()).paths.conf;
    std::fs::write(&conf, "host=127.0.0.1\nport=8080\nenabled=true\n").expect("conf");
    let mut daemon = ToolsDaemon::new(
        host_with_user(&root.path().join("home")),
        FakeTransport::serving(&[]),
        config(root.path()),
    );
    let outcome = daemon.run_once();
    assert!(
        matches!(outcome, DaemonOutcome::Failed { .. }),
        "{outcome:?}"
    );
    let first = daemon.failures;
    assert_eq!(first, 1);
    assert_eq!(
        outcome.delay(&daemon.config().timing, first),
        Duration::from_secs(5)
    );
    let outcome = daemon.run_once();
    assert!(
        matches!(outcome, DaemonOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.delay(&daemon.config().timing, daemon.failures),
        Duration::from_secs(10),
        "the backoff doubles"
    );
    // It keeps doubling but never passes the cap.
    assert_eq!(
        DaemonOutcome::Failed {
            detail: String::new()
        }
        .delay(&daemon.config().timing, 64),
        Duration::from_secs(60)
    );
}

#[test]
fn daemon_honors_the_off_signal_without_unloading() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf(root.path(), 8080, false);
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("Library/LaunchAgents")).expect("launch agents");
    std::fs::write(
        home.join("Library/LaunchAgents").join(PLIST_NAME),
        b"existing plist",
    )
    .expect("existing agent");
    let mut daemon = ToolsDaemon::new(
        host_with_user(&home),
        FakeTransport::serving(&[]),
        config(root.path()),
    );
    let outcome = daemon.run_once();
    assert_eq!(outcome, DaemonOutcome::Idle { reason: "off" });
    assert_eq!(
        outcome.delay(&daemon.config().timing, 0),
        Duration::from_secs(30)
    );
    assert!(
        daemon.host.commands.is_empty(),
        "{:?}",
        daemon.host.commands
    );
    assert_eq!(
        std::fs::read(home.join("Library/LaunchAgents").join(PLIST_NAME)).expect("plist kept"),
        b"existing plist",
        "off never unloads or deletes the user agent"
    );
}

#[test]
fn daemon_refuses_a_tampered_hash() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf(root.path(), 8080, true);
    let served = manifest(b"good-agent", &[]);
    // The transport hands out different bytes than the manifest names.
    let transport = FakeTransport {
        files: [(AGENT_BINARY_NAME.to_owned(), b"evil-agent".to_vec())]
            .into_iter()
            .collect(),
        manifest: Ok(Fetched::Manifest(served)),
        ..FakeTransport::serving(&[])
    };
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));
    let outcome = daemon.run_once();
    let DaemonOutcome::Failed { detail } = outcome else {
        panic!("expected Failed, got {outcome:?}");
    };
    assert!(detail.contains("sha256 mismatch"), "{detail}");
    assert!(
        !home
            .join(".local/share/reims")
            .join(AGENT_BINARY_NAME)
            .exists(),
        "nothing unverified was published"
    );
}

#[test]
fn daemon_self_updates_from_the_same_manifest() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf(root.path(), 8080, true);
    let root_tools = root.path().join("root-tools");
    std::fs::create_dir_all(&root_tools).expect("root tools");
    std::fs::write(root_tools.join(AGENT_BINARY_NAME), b"old-agent").expect("old daemon");
    let transport = FakeTransport::serving(&[(AGENT_BINARY_NAME, b"new-agent")])
        .with_manifest(manifest(b"new-agent", &[]));
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));
    assert_eq!(daemon.run_once(), DaemonOutcome::SelfUpdated);
    assert_eq!(
        std::fs::read(root_tools.join(AGENT_BINARY_NAME)).expect("updated daemon"),
        b"new-agent"
    );
}

/// The daemon reads the manifest from the `/tools` route only: a poisoned
/// manifest in the guest-writable share is never consulted, and the verified
/// tools payload is what lands in the user's home.
#[test]
fn daemon_never_reads_a_share_sourced_manifest() {
    let root = tempfile::tempdir().expect("temp dir");
    let share = root.path().join("share");
    let tools = root.path().join("guest-tools");
    std::fs::create_dir_all(&share).expect("share");
    std::fs::create_dir_all(&tools).expect("tools");
    let agent = b"tools-agent";
    let plist = b"<plist><string>/usr/local/bin/guest-agent</string></plist>";
    let manifest_text = format!(
        "version=0.6.4\nsize={}\nsha256={}\nfile={PLIST_NAME} size={} sha256={}\n",
        agent.len(),
        sha256_hex(agent),
        plist.len(),
        sha256_hex(plist)
    );
    std::fs::write(tools.join(VERSION_MANIFEST_NAME), &manifest_text).expect("tools manifest");
    std::fs::write(tools.join(AGENT_BINARY_NAME), agent).expect("tools agent");
    std::fs::write(tools.join(PLIST_NAME), plist).expect("tools plist");
    // The share advertises a "newer" agent nobody serves.
    std::fs::write(
        share.join(VERSION_MANIFEST_NAME),
        format!("version=9.9.9\nsize=1\nsha256={}\n", "0".repeat(64)),
    )
    .expect("poisoned share manifest");

    let conf = root.path().join("scratch");
    std::fs::create_dir_all(&conf).expect("scratch");
    let (stop_tx, bridge_thread, address) = {
        let (sender, receiver) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let share = share.clone();
        let tools = tools.clone();
        let handle = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .expect("bind");
                let address = listener.local_addr().expect("addr");
                sender.send(address).expect("address");
                let config =
                    reims_guest_bridge::BridgeConfig::new(0, "secret", share).with_tools_dir(tools);
                tokio::select! {
                    _ = stop_rx => {}
                    _ = reims_guest_bridge::serve_on(listener, config) => {}
                }
            });
        });
        (stop_tx, handle, receiver.recv().expect("bridge address"))
    };

    write_conf(root.path(), address.port(), true);
    let root_tools = root.path().join("root-tools");
    std::fs::create_dir_all(&root_tools).expect("root tools");
    std::fs::write(root_tools.join(AGENT_BINARY_NAME), agent).expect("daemon binary");
    // The fake console user's home must be a real directory; point dscl at it.
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let host = FakeHost::responding(&[
        ("/usr/bin/stat -f %u /dev/console", "501\n"),
        (
            "/usr/bin/dscl . -search /Users UniqueID 501",
            "tester\tUniqueID\t501\n",
        ),
        (
            "/usr/bin/dscl . -read /Users/tester NFSHomeDirectory",
            &format!("NFSHomeDirectory: {}\n", home.display()),
        ),
        ("/usr/bin/id -g tester", "20\n"),
    ]);
    let transport = BridgeTransport::new(format!("127.0.0.1:{}", address.port()), "secret", &conf)
        .expect("transport");
    let mut daemon = ToolsDaemon::new(host, transport, config(root.path()));
    let outcome = daemon.run_once();
    assert_eq!(outcome, DaemonOutcome::Bootstrapped { uid: 501 });
    assert_eq!(
        std::fs::read(home.join(".local/share/reims").join(AGENT_BINARY_NAME)).expect("agent"),
        agent,
        "the verified tools payload, never the share's 9.9.9 claim"
    );
    let _ = stop_tx.send(());
    let _ = bridge_thread.join();
}

/// Writes a root conf with an explicit host/token/enabled for migration tests.
fn write_conf_full(root: &Path, host: &str, port: u16, token: &str, enabled: Option<bool>) {
    let conf = config(root).paths.conf;
    std::fs::create_dir_all(conf.parent().expect("conf parent")).expect("conf dir");
    let mut text = format!("host={host}\nport={port}\ntoken={token}\nmin_uid=500\n");
    if let Some(enabled) = enabled {
        text.push_str(&format!("enabled={enabled}\n"));
    }
    std::fs::write(&conf, text).expect("conf");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o600))
            .expect("root-only conf");
    }
}

fn write_daemon_binary(root: &Path, bytes: &[u8]) {
    let dir = config(root).paths.install_root;
    std::fs::create_dir_all(&dir).expect("root tools");
    std::fs::write(dir.join(AGENT_BINARY_NAME), bytes).expect("daemon binary");
}

fn served_daemon_conf(host: &str, port: u16, token: &str) -> Vec<u8> {
    format!("host={host}\nport={port}\ntoken={token}\nmin_uid=500\n").into_bytes()
}

fn manifest_with_daemon_conf(agent: &[u8], daemon_conf: &[u8], user_conf: &[u8]) -> AgentManifest {
    manifest(
        agent,
        &[
            (DAEMON_CONF_NAME, daemon_conf),
            (CONF_NAME, user_conf),
            (
                PLIST_NAME,
                b"<plist><string>/usr/local/bin/guest-agent</string></plist>",
            ),
        ],
    )
}

/// Changing the network mode or bridge port on the host rewrites the served
/// daemon conf; the root daemon verifies it against the manifest, replaces its
/// root-only conf atomically and exits so launchd restarts its transport on the
/// new bridge.
#[test]
fn root_daemon_reconciles_host_and_port_from_the_served_daemon_conf() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf_full(root.path(), "10.0.2.2", 8080, "old-token", None);
    write_daemon_binary(root.path(), b"agent-v1");
    let served = served_daemon_conf("10.222.0.2", 9090, "old-token");
    let user_conf = b"host=10.222.0.2\nport=9090\ntoken=old-token\nenabled=true\n";
    let manifest = manifest_with_daemon_conf(b"agent-v1", &served, user_conf);
    let transport = FakeTransport::serving(&[
        (DAEMON_CONF_NAME, &served),
        (CONF_NAME, user_conf),
        (
            PLIST_NAME,
            b"<plist><string>/usr/local/bin/guest-agent</string></plist>",
        ),
        (AGENT_BINARY_NAME, b"agent-v1"),
    ])
    .with_manifest(manifest);
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));
    assert_eq!(daemon.run_once(), DaemonOutcome::ConfUpdated);
    let written = std::fs::read_to_string(config(root.path()).paths.conf).expect("root conf");
    assert_eq!(written, String::from_utf8(served.clone()).expect("utf8"));
    assert!(
        daemon
            .host
            .chowns
            .iter()
            .any(|(_, uid, gid)| (*uid, *gid) == (0, 0))
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(config(root.path()).paths.conf)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the root conf carries the bearer token");
    }
    // Simulate launchd KeepAlive: a fresh daemon with a transport bound to
    // the new authority now installs the user agent with the new conf.
    let mut restarted = ToolsDaemon::new(
        host_with_user(&home),
        FakeTransport::serving(&[
            (DAEMON_CONF_NAME, &served),
            (CONF_NAME, user_conf),
            (
                PLIST_NAME,
                b"<plist><string>/usr/local/bin/guest-agent</string></plist>",
            ),
            (AGENT_BINARY_NAME, b"agent-v1"),
        ])
        .with_manifest(manifest_with_daemon_conf(b"agent-v1", &served, user_conf)),
        config(root.path()),
    );
    assert_eq!(
        restarted.run_once(),
        DaemonOutcome::Bootstrapped { uid: 501 }
    );
}

/// A stale `enabled=false` baked into an older REIMSPROV root conf no longer
/// keeps the daemon idling once the launcher turns guest tools on: the served
/// daemon conf clears it and the next launchd start installs the user agent.
#[test]
fn root_daemon_activates_when_the_switch_turns_on_without_baking_enabled_false() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf_full(root.path(), "10.0.2.2", 8080, "secret", Some(false));
    write_daemon_binary(root.path(), b"agent-v1");
    let served = served_daemon_conf("10.0.2.2", 8080, "secret");
    let user_conf = b"host=10.0.2.2\nport=8080\ntoken=secret\nenabled=true\n";
    let transport = FakeTransport::serving(&[(DAEMON_CONF_NAME, &served)])
        .with_manifest(manifest_with_daemon_conf(b"agent-v1", &served, user_conf));
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));
    assert_eq!(daemon.run_once(), DaemonOutcome::ConfUpdated);
    assert!(
        !std::fs::read_to_string(config(root.path()).paths.conf)
            .expect("root conf")
            .contains("enabled=false")
    );
    // With the bridge off (403), the same stale conf stays idle without
    // touching any user files.
    let mut off = ToolsDaemon::new(
        host_with_user(&home),
        FakeTransport {
            manifest: Ok(Fetched::Off),
            ..FakeTransport::serving(&[])
        },
        config(root.path()),
    );
    assert_eq!(
        off.run_once(),
        DaemonOutcome::Idle {
            reason: "no-manifest"
        }
    );
    assert!(off.host.commands.is_empty(), "{:?}", off.host.commands);
}

/// A rotated `bridge.token` reaches the root daemon through the manifest-
/// verified daemon conf (the bridge grants the previous token access to that
/// conf only); the daemon exits for restart with the current token.
#[test]
fn root_daemon_reconciles_a_rotated_token() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf_full(root.path(), "10.0.2.2", 8080, "old-token", None);
    write_daemon_binary(root.path(), b"agent-v1");
    let served = served_daemon_conf("10.0.2.2", 8080, "new-token");
    let user_conf = b"host=10.0.2.2\nport=8080\ntoken=new-token\nenabled=true\n";
    let transport = FakeTransport::serving(&[(DAEMON_CONF_NAME, &served)])
        .with_manifest(manifest_with_daemon_conf(b"agent-v1", &served, user_conf));
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));
    assert_eq!(daemon.run_once(), DaemonOutcome::ConfUpdated);
    assert!(
        std::fs::read_to_string(config(root.path()).paths.conf)
            .expect("root conf")
            .contains("token=new-token\n")
    );
}

/// A network-mode change moves the bridge host (10.0.2.2 ↔ 10.222.0.2). The
/// root daemon tries the fallback SLIRP gateways when its conf's old host is
/// unreachable, reconciles its conf from the real bridge and recovers without
/// any manual launchd work.
#[test]
fn root_daemon_reconciles_across_a_network_mode_host_change() {
    let root = tempfile::tempdir().expect("temp dir");
    let share = root.path().join("share");
    let tools = root.path().join("guest-tools");
    std::fs::create_dir_all(&share).expect("share");
    std::fs::create_dir_all(&tools).expect("tools");
    let conf_dir = root.path().join("scratch");
    std::fs::create_dir_all(&conf_dir).expect("scratch");

    let (stop_tx, bridge_thread, port) = {
        let (sender, receiver) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let share = share.clone();
        let tools = tools.clone();
        let handle = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async move {
                let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
                    .await
                    .expect("bind");
                sender.send(address.port()).expect("address");
                let config =
                    reims_guest_bridge::BridgeConfig::new(0, "secret", share).with_tools_dir(tools);
                tokio::select! {
                    _ = stop_rx => {}
                    _ = reims_guest_bridge::serve_on(listener, config) => {}
                }
            });
        });
        (stop_tx, handle, receiver.recv().expect("bridge port"))
    };
    // Serve a real bridge on the new host/port with a manifest-covered daemon
    // conf naming that new address.
    let daemon_conf = format!("host=127.0.0.1\nport={port}\ntoken=secret\nmin_uid=500\n");
    let agent = b"agent-v1";
    let plist = b"<plist><string>/usr/local/bin/guest-agent</string></plist>";
    let user_conf = format!("host=127.0.0.1\nport={port}\ntoken=secret\nenabled=true\n");
    let manifest_text = format!(
        "version=0.6.4\nsize={}\nsha256={}\nfile={DAEMON_CONF_NAME} size={} sha256={}\nfile={CONF_NAME} size={} sha256={}\nfile={PLIST_NAME} size={} sha256={}\n",
        agent.len(),
        sha256_hex(agent),
        daemon_conf.len(),
        sha256_hex(daemon_conf.as_bytes()),
        user_conf.len(),
        sha256_hex(user_conf.as_bytes()),
        plist.len(),
        sha256_hex(plist),
    );
    std::fs::write(tools.join(VERSION_MANIFEST_NAME), manifest_text).expect("manifest");
    std::fs::write(tools.join(DAEMON_CONF_NAME), &daemon_conf).expect("daemon conf");
    std::fs::write(tools.join(CONF_NAME), &user_conf).expect("user conf");
    std::fs::write(tools.join(PLIST_NAME), plist).expect("plist");
    std::fs::write(tools.join(AGENT_BINARY_NAME), agent).expect("agent");

    // Old NAT host is unreachable; only the fallback authority reaches the
    // bridge at the new management host.
    write_conf_full(root.path(), "10.0.2.2", 1, "secret", None);
    write_daemon_binary(root.path(), agent);
    let transport = BridgeTransport::new("10.0.2.2:1", "secret", &conf_dir)
        .expect("transport")
        .with_fallback_authorities([format!("127.0.0.1:{port}")], "secret");
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));
    assert_eq!(daemon.run_once(), DaemonOutcome::ConfUpdated);
    assert_eq!(
        std::fs::read_to_string(config(root.path()).paths.conf).expect("root conf"),
        daemon_conf,
        "the daemon migrated to the new bridge host"
    );
    let _ = stop_tx.send(());
    let _ = bridge_thread.join();
}

#[test]
fn pkg_helper_opt_in_and_root_job_wiring() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let conf_path = config(root).paths.conf;
    std::fs::create_dir_all(conf_path.parent().expect("conf parent")).expect("conf dir");
    let share = root.join("share");
    std::fs::create_dir_all(
        share
            .join(".apps-inbox")
            .join("6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70"),
    )
    .expect("share inbox");
    let write_conf = |pkg_helper: &str| {
        std::fs::write(
            &conf_path,
            format!(
                "host=127.0.0.1\nport=8080\ntoken=secret\nenabled=true\nmin_uid=500\npkg_helper={pkg_helper}\nshare_root={}\n",
                share.display()
            ),
        )
        .expect("conf");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&conf_path, std::fs::Permissions::from_mode(0o600))
                .expect("root-only conf");
        }
    };
    write_conf("0");
    let mut daemon = ToolsDaemon::new(
        FakeHost::responding(&[]),
        FakeTransport::serving(&[]),
        config(root),
    )
    .with_pkg_platform(std::sync::Arc::new(
        crate::apps::platform::UnavailablePlatform,
    ));
    assert!(!daemon.pkg_helper_enabled());
    write_conf("1");
    assert!(daemon.pkg_helper_enabled());
    let conf = super::DaemonConf::load(&conf_path)
        .expect("load conf")
        .expect("conf");
    let job = serde_json::to_vec(&serde_json::json!({
        "v": 1,
        "id": "6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70",
        "op": "install_pkg",
        "args": {
            "path": ".apps-inbox/6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70/Foo.pkg",
            "sha256": "a".repeat(64),
            "replace": false,
        },
        "ttl_ms": 600000,
        "lease_ms": 30000,
        "created_ms": 1,
    }))
    .expect("job json");
    daemon.handle_root_pkg_job(&job, &conf);
    assert_eq!(daemon.transport.root_results.len(), 1);
    let value: serde_json::Value =
        serde_json::from_slice(&daemon.transport.root_results[0]).expect("result json");
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "InvalidPath");
    // A wrong op is answered with Unsupported and never reaches the installer.
    let other = serde_json::to_vec(&serde_json::json!({
        "v": 1,
        "id": "11111111-1111-4111-8111-111111111111",
        "op": "uninstall",
        "args": {"bundle": "com.example.Foo"},
        "ttl_ms": 60000,
        "lease_ms": 30000,
        "created_ms": 1,
    }))
    .expect("job json");
    daemon.handle_root_pkg_job(&other, &conf);
    let value: serde_json::Value =
        serde_json::from_slice(daemon.transport.root_results.last().expect("result"))
            .expect("result json");
    assert_eq!(value["error"]["code"], "Unsupported");
}

#[test]
fn root_daemon_refuses_a_tampered_daemon_conf() {
    let root = tempfile::tempdir().expect("temp dir");
    write_conf_full(root.path(), "10.0.2.2", 8080, "secret", None);
    let before = std::fs::read_to_string(config(root.path()).paths.conf).expect("root conf");
    let served = served_daemon_conf("10.222.0.2", 9090, "evil-token");
    let transport = FakeTransport {
        files: [(DAEMON_CONF_NAME.to_owned(), b"host=evil\n".to_vec())]
            .into_iter()
            .collect(),
        manifest: Ok(Fetched::Manifest(manifest_with_daemon_conf(
            b"agent-v1",
            &served,
            b"",
        ))),
        ..FakeTransport::serving(&[])
    };
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut daemon = ToolsDaemon::new(host_with_user(&home), transport, config(root.path()));
    let DaemonOutcome::Failed { detail } = daemon.run_once() else {
        panic!("expected Failed");
    };
    assert!(detail.contains("sha256 mismatch"), "{detail}");
    assert_eq!(
        std::fs::read_to_string(config(root.path()).paths.conf).expect("root conf"),
        before,
        "the tampered conf never replaced the root conf"
    );
}
