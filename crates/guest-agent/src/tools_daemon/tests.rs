//! Daemon tests: the whole reconcile pass over a recording host and a fake
//! (or real-bridge) transport, so the macOS logic is exercised on every
//! host without launchd or a real console.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::update::{
    AGENT_BINARY_NAME, AgentManifest, CONF_NAME, ManifestFile, PLIST_NAME, VERSION_MANIFEST_NAME,
    sha256_hex,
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
