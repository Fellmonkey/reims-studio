use super::linux_tap_decision;
use reims_packetbridge::Adapter;
use std::path::Path;

/// One enumerated adapter as the decision reads it: `status` is the
/// sysfs-style `"Up"`/`"Disconnected"` spelling.
fn adapter(name: &str, status: &str) -> Adapter {
    Adapter {
        key: name.to_owned(),
        index: 0,
        guid: String::new(),
        name: name.to_owned(),
        description: String::new(),
        status: status.to_owned(),
        speed: String::new(),
        wireless: false,
        loopback: false,
        is_bridge: false,
        bridge_of: None,
        members: Vec::new(),
    }
}

fn bridge(name: &str) -> Adapter {
    Adapter {
        is_bridge: true,
        ..adapter(name, "Up")
    }
}

#[test]
fn tap_decision_cold_start_plans_the_full_sequence() {
    let adapters = vec![bridge("reimsbr0"), adapter("eth0", "Up")];
    let (plan, created) =
        linux_tap_decision("testvm", "eth0", false, None, &adapters, Some("alice"))
            .expect("cold-start decision");
    assert!(created, "the TAP does not exist yet, so it is created");
    assert!(plan.create_tap && plan.attach_uplink && plan.attach_tap && plan.tap_up);
    assert!(!plan.bridge_up, "reimsbr0 is already up");
    assert_eq!(plan.user, "alice");
    assert_eq!(plan.bridge, "reimsbr0");
    assert_eq!(plan.uplink, "eth0");
}

#[test]
fn tap_decision_refuses_a_missing_shared_bridge() {
    let adapters = vec![adapter("eth0", "Up")];
    let error = linux_tap_decision("testvm", "eth0", false, None, &adapters, Some("alice"))
        .expect_err("no reimsbr0 must refuse");
    assert!(error.contains("reimsbr0 does not exist"), "{error}");
}

#[test]
fn tap_decision_refuses_an_uplink_that_is_a_port_of_a_foreign_bridge() {
    let adapters = vec![bridge("reimsbr0"), adapter("eth0", "Up")];
    let error = linux_tap_decision(
        "testvm",
        "eth0",
        false,
        Some("br0"),
        &adapters,
        Some("alice"),
    )
    .expect_err("a port of br0 must refuse instead of being moved");
    assert!(error.contains("already a port of bridge br0"), "{error}");
}

#[test]
fn tap_decision_refuses_an_occupied_tap_name() {
    let tap = reims_packetbridge::tap_ifname_for("testvm");
    let mut occupant = adapter(&tap, "Up");
    occupant.loopback = true;
    let adapters = vec![bridge("reimsbr0"), adapter("eth0", "Up"), occupant];
    let error = linux_tap_decision("testvm", "eth0", false, None, &adapters, Some("alice"))
        .expect_err("an occupied TAP name must refuse");
    assert!(
        error.contains(&format!(
            "interface {tap} already exists and is not a free TAP name"
        )),
        "{error}"
    );
}

#[test]
fn tap_decision_refuses_an_invalid_user_when_creating_the_tap() {
    let adapters = vec![bridge("reimsbr0"), adapter("eth0", "Up")];
    for user in [
        None,
        Some(""),
        Some("bad user"),
        Some("a;rm -rf /"),
        Some("-root"),
    ] {
        let error = linux_tap_decision("testvm", "eth0", false, None, &adapters, user)
            .expect_err("an unusable owner name must refuse");
        assert!(
            error.contains("no validated user name"),
            "{user:?}: {error}"
        );
    }
}

/// The sysfs fixture reader behind `bridge_stats`' Linux arm:
/// byte counters pass through, dropped is `rx_dropped +
/// tx_dropped`, and a missing counter file or an unsafe
/// interface name reads as no-stats (`None`), never a guess.
#[test]
fn tap_sysfs_stats_reads_bytes_and_sums_dropped_counters() {
    use super::tap_sysfs_stats_at;

    let dir = tempfile::tempdir().expect("temp dir");
    let stats = dir.path().join("rstap0/statistics");
    std::fs::create_dir_all(&stats).expect("statistics dir");
    for (file, value) in [
        ("tx_bytes", "4096"),
        ("rx_bytes", "8192"),
        ("tx_dropped", "3"),
        ("rx_dropped", "4"),
    ] {
        std::fs::write(stats.join(file), format!("{value}\n")).expect("counter file");
    }
    assert_eq!(
        tap_sysfs_stats_at(dir.path(), "rstap0"),
        Some((4096, 8192, 7)),
        "sent/received pass through; dropped sums both directions"
    );
    // A missing counter (device gone) reads as no stats line.
    std::fs::remove_file(stats.join("tx_dropped")).expect("drop one counter");
    assert_eq!(tap_sysfs_stats_at(dir.path(), "rstap0"), None);
    // An unsafe interface name never reaches the filesystem join.
    assert_eq!(tap_sysfs_stats_at(dir.path(), "../rstap0"), None);
    assert_eq!(tap_sysfs_stats_at(dir.path(), "-rstap0"), None);
}

#[test]
fn tap_decision_warm_attach_needs_no_user_and_no_creation() {
    let tap = reims_packetbridge::tap_ifname_for("testvm");
    let mut existing = adapter(&tap, "Up");
    existing.bridge_of = Some(String::from("reimsbr0"));
    let adapters = vec![bridge("reimsbr0"), adapter("eth0", "Up"), existing];
    let (plan, created) =
        linux_tap_decision("testvm", "eth0", false, Some("reimsbr0"), &adapters, None)
            .expect("warm attach needs no owner name");
    assert!(!created);
    assert!(!plan.create_tap && !plan.attach_uplink && !plan.attach_tap && !plan.tap_up);
    assert!(plan.commands().is_empty(), "{:?}", plan.commands());
}

/// Only a proven bridge membership skips the elevated prepare: an
/// unbridged adapter and an unanswerable probe both prepare (the
/// operation is idempotent), so a `netsh` failure can never start an
/// unbridged TAP silently.
#[test]
fn tap_prepare_decision_only_skips_a_proven_bridged_adapter() {
    use super::{TapPrepare, tap_prepare_decision};
    for (bridged, expected) in [
        (Some(true), TapPrepare::Skip),
        (Some(false), TapPrepare::Prepare),
        (None, TapPrepare::Prepare),
    ] {
        assert_eq!(tap_prepare_decision(bridged), expected, "{bridged:?}");
    }
}

/// The management relay's runtime role in the current shape:
/// bridge/off starts bind its two listeners (the rendered QEMU
/// management chardevs connect as clients and abort the launch
/// without them), while NAT binds nothing. No QEMU object attaches
/// those chardevs, so no frames are asserted — the guest-bridge
/// portal rides the management netdev's `guestfwd`.
#[test]
fn off_mode_session_binds_the_management_relay_listeners() {
    use super::{close_network_session, open_network_session};
    use reims_core::prelude::{NetworkConfig, NetworkMode, VmConfig};

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "relay-listener-off";
    let mut config = VmConfig::new(name);
    config.set_network_config(NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    let sockets = crate::actions::ctl::network_socket_paths(root, name);
    let _token = open_network_session(root, name, &config).expect("off-mode session opens");
    assert!(
        sockets.mgmt_out.exists(),
        "the relay binds the output chardev listener: {}",
        sockets.mgmt_out.display()
    );
    assert!(
        sockets.mgmt_in.exists(),
        "the relay binds the input chardev listener: {}",
        sockets.mgmt_in.display()
    );
    assert!(
        !sockets.bridge.exists(),
        "off mode has no main-bridge listener: {}",
        sockets.bridge.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        UnixStream::connect(&sockets.mgmt_out).expect("listener accepts the chardev client");
        UnixStream::connect(&sockets.mgmt_in).expect("listener accepts the chardev client");
    }
    close_network_session(name);
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        assert!(
            UnixStream::connect(&sockets.mgmt_out).is_err(),
            "the output listener must close with the session"
        );
        assert!(
            UnixStream::connect(&sockets.mgmt_in).is_err(),
            "the input listener must close with the session"
        );
    }

    // NAT binds no listener at all.
    let mut nat = VmConfig::new("relay-listener-nat");
    nat.set_network_config(NetworkConfig::nat());
    let nat_sockets = crate::actions::ctl::network_socket_paths(root, "relay-listener-nat");
    let _token = open_network_session(root, "relay-listener-nat", &nat).expect("NAT session");
    assert!(!nat_sockets.mgmt_out.exists());
    assert!(!nat_sockets.mgmt_in.exists());
    assert!(!nat_sockets.bridge.exists());
    close_network_session("relay-listener-nat");
}

/// A config whose session binds only the management relay listeners
/// (off mode, no uplink, no TAP): the cheapest real session for the
/// concurrency tests.
fn off_mode_config(name: &str) -> reims_core::prelude::VmConfig {
    use reims_core::prelude::{NetworkConfig, NetworkMode, VmConfig};

    let mut config = VmConfig::new(name);
    config.set_network_config(NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    config
}

/// Whether the AF_UNIX listener at `path` is still accepting: the
/// relay listener is the only server on that path, so a connect
/// proves it is alive and a refused one proves it is gone.
fn listener_accepts(path: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(path).is_ok()
    }
    #[cfg(windows)]
    {
        uds_windows::UnixStream::connect(path).is_ok()
    }
}

/// Generation of the registry's current session for `name`, if any.
fn current_generation(name: &str) -> Option<u64> {
    super::lock_sessions()
        .get(name)?
        .session
        .as_ref()
        .map(|session| session.generation)
}

/// A start that fails after a newer start for the same VM opened its
/// session must not close that newer session: closes carry the token
/// of the open they belong to.
#[test]
fn stale_start_failure_does_not_close_the_newer_network_session() {
    use super::{close_network_session_if, open_network_session};

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "stale-start-close";
    let config = off_mode_config(name);
    let sockets = crate::actions::ctl::network_socket_paths(root, name);

    let stale = open_network_session(root, name, &config).expect("first session");
    let current = open_network_session(root, name, &config).expect("second session");
    assert_eq!(
        current_generation(name),
        Some(current.0),
        "the second open owns the registry"
    );

    close_network_session_if(name, stale);

    assert!(
        listener_accepts(&sockets.mgmt_out),
        "a stale close must not touch the newer session's output listener"
    );
    assert!(
        listener_accepts(&sockets.mgmt_in),
        "a stale close must not touch the newer session's input listener"
    );
    assert_eq!(current_generation(name), Some(current.0));

    close_network_session_if(name, current);
    assert!(
        !listener_accepts(&sockets.mgmt_out),
        "the owning token closes the output listener"
    );
    assert!(
        !listener_accepts(&sockets.mgmt_in),
        "the owning token closes the input listener"
    );
    assert_eq!(current_generation(name), None);
}

/// A close that runs while an open is still waiting for the
/// lifecycle lock supersedes that open: whatever wins the lock,
/// nothing stays bound afterwards (the insert-after-close leak).
#[test]
fn a_close_during_open_does_not_let_the_session_install_afterwards() {
    use super::{close_network_session, op_lock_path, open_network_session};
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "close-during-open";
    let config = off_mode_config(name);
    let sockets = crate::actions::ctl::network_socket_paths(root, name);

    // Hold the lifecycle lock the open will wait on.
    let held = crate::fsutil::FileLock::try_acquire(&op_lock_path(root, name))
        .expect("lock file opens")
        .expect("the lifecycle lock is free");

    let root_owned = root.to_path_buf();
    let name_owned = name.to_owned();
    let worker =
        std::thread::spawn(move || open_network_session(&root_owned, &name_owned, &config));

    // Wait until the open has claimed its generation: it claims
    // before it waits on the lock.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let claimed = super::lock_sessions()
            .get(name)
            .is_some_and(|state| state.latest_generation > 0 && state.session.is_none());
        if claimed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the open never claimed a generation"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // A stop closes while the open is blocked: the close now waits for
    // the same lifecycle lock instead of taking the session behind the
    // opener's back.
    let close_name = name.to_owned();
    let closer = std::thread::spawn(move || close_network_session(&close_name));
    drop(held);

    // Either the open was superseded (Err) or it installed and the
    // close took its session; the final state is the same.
    let _ = worker.join().expect("open thread");
    closer.join().expect("close thread");
    assert!(
        !listener_accepts(&sockets.mgmt_out),
        "no output listener after the close"
    );
    assert!(
        !listener_accepts(&sockets.mgmt_in),
        "no input listener after the close"
    );
    assert_eq!(current_generation(name), None);
}

/// A close by token must not be scared off by a newer open that only
/// claimed a generation and then failed: the token's installed
/// session would stay open forever. Only the token's own generation
/// is consumed, so the newer claim still survives.
#[test]
fn a_close_by_token_closes_its_session_after_a_newer_claim() {
    use super::{
        NetworkSessionToken, PacketBridgeSession, VmNetworkState, close_network_session_if,
    };

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "token-close-after-newer-claim";
    {
        let mut sessions = super::lock_sessions();
        sessions.insert(
            name.to_owned(),
            VmNetworkState {
                root: root.to_path_buf(),
                // A newer open claimed generation 9 but never installed.
                latest_generation: 9,
                closed_through: 0,
                session: Some(PacketBridgeSession {
                    generation: 5,
                    bridge: None,
                    relay: None,
                    windows_tap: None,
                    linux_tap: None,
                    linux_tap_created: false,
                }),
            },
        );
    }

    close_network_session_if(name, NetworkSessionToken(5));

    let sessions = super::lock_sessions();
    let state = sessions.get(name).expect("the slot survives");
    assert!(state.session.is_none(), "the token's session is closed");
    assert_eq!(
        state.closed_through, 5,
        "only the token's generation is consumed"
    );
    assert_eq!(state.latest_generation, 9, "the newer claim survives");
}

/// A close is a lifecycle operation too: it waits (bounded) for an
/// in-flight open's `op.lock` instead of taking the session while the
/// opener in another process is still building it.
#[test]
fn a_close_waits_for_the_lifecycle_lock_before_taking_the_session() {
    use super::{close_network_session, op_lock_path, open_network_session};

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "close-waits-for-op-lock";
    let config = off_mode_config(name);
    let token = open_network_session(root, name, &config).expect("session");
    let held = crate::fsutil::FileLock::try_acquire(&op_lock_path(root, name))
        .expect("lock file opens")
        .expect("the lifecycle lock is free");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let name_owned = name.to_owned();
    let closer = std::thread::spawn(move || {
        started_tx.send(()).expect("started");
        close_network_session(&name_owned);
    });
    started_rx.recv().expect("closer started");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        current_generation(name),
        Some(token.0),
        "the close must wait for the lifecycle lock, not take the session behind it"
    );
    drop(held);
    closer.join().expect("closer");
    assert_eq!(
        current_generation(name),
        None,
        "the close takes the session once the lock is free"
    );
}

/// The post-install re-check: once a close has taken the session, the
/// generation is no longer current, so an open cannot return its
/// token as if the session were still installed.
#[test]
fn a_session_taken_by_a_close_is_not_current() {
    use super::{close_network_session, installed_session_is_current, open_network_session};

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "post-install-recheck";
    let config = off_mode_config(name);
    let token = open_network_session(root, name, &config).expect("session");
    assert!(installed_session_is_current(name, token.0));
    close_network_session(name);
    assert!(
        !installed_session_is_current(name, token.0),
        "a session taken by a close is not current"
    );
}

/// A newer open that has merely claimed a generation already supersedes
/// the installed one: the post-install re-check must not hand the older
/// open a token as if its session were still the current one.
#[test]
fn a_newer_claim_makes_the_installed_session_not_current() {
    use super::{PacketBridgeSession, VmNetworkState, installed_session_is_current};

    let name = "newer-claim-not-current";
    {
        let mut sessions = super::lock_sessions();
        sessions.insert(
            name.to_owned(),
            VmNetworkState {
                root: std::path::PathBuf::from("unused"),
                // A newer open claimed generation 9; generation 5 is
                // still the one installed.
                latest_generation: 9,
                closed_through: 0,
                session: Some(PacketBridgeSession {
                    generation: 5,
                    bridge: None,
                    relay: None,
                    windows_tap: None,
                    linux_tap: None,
                    linux_tap_created: false,
                }),
            },
        );
    }
    assert!(
        !installed_session_is_current(name, 5),
        "an installed session is not current once a newer open claimed the VM"
    );
    super::lock_sessions().remove(name);
}

/// The close path's lifecycle-lock wait is short and bounded: when the
/// lock stays held it gives up, reports, and still closes the session
/// through the registry watermark instead of blocking the stop.
#[test]
fn a_close_that_cannot_take_the_lifecycle_lock_falls_back_to_the_watermark() {
    use super::{close_network_session_with_wait, op_lock_path, open_network_session};
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "close-lock-fallback";
    let config = off_mode_config(name);
    let sockets = crate::actions::ctl::network_socket_paths(root, name);
    let _token = open_network_session(root, name, &config).expect("session");
    let held = crate::fsutil::FileLock::try_acquire(&op_lock_path(root, name))
        .expect("lock file opens")
        .expect("the lifecycle lock is free");

    let started = Instant::now();
    close_network_session_with_wait(name, Duration::from_millis(50));
    let elapsed = started.elapsed();
    drop(held);

    assert!(
        elapsed < Duration::from_secs(10),
        "the close must not block on the held lock, took {elapsed:?}"
    );
    assert!(
        !listener_accepts(&sockets.mgmt_out),
        "the fallback still takes and closes the session"
    );
    assert_eq!(current_generation(name), None);
}

/// The management-MAC mint is a locked read-modify-write: a caller's
/// stale config must not overwrite fields another writer saved after
/// the caller's read.
#[test]
fn ensure_network_mgmt_mac_writes_only_its_own_field() {
    use super::ensure_network_mgmt_mac;
    use reims_core::prelude::{NetworkConfig, NetworkMode, VmConfig, effective_network_config};

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let name = "mgmt-mac-locked";
    let vm_dir = root.join("vms").join(name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let mut saved = VmConfig::new(name);
    saved.set_network_config(NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: None,
    });
    saved.installer_attached = true;
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &saved).expect("saved vm");

    // The caller's copy predates the installer flag: the old unlocked
    // whole-config write would have persisted this stale copy.
    let mut stale = saved.clone();
    stale.installer_attached = false;
    ensure_network_mgmt_mac(root, name, &mut stale).expect("mint");

    let on_disk = crate::vm::read_vm_config(root, name).expect("read back");
    assert!(on_disk.installer_attached, "the concurrent field survives");
    let minted = effective_network_config(&on_disk)
        .mgmt_mac
        .expect("management MAC minted");
    assert_eq!(
        effective_network_config(&stale).mgmt_mac.as_deref(),
        Some(minted.as_str()),
        "the caller gets the persisted config back"
    );
}

/// Opens and closes race for one VM; whatever the interleaving, the
/// final close leaves no listener bound and no session behind.
#[test]
fn concurrent_open_close_loop_leaves_no_listener_after_the_final_close() {
    use super::{close_network_session, close_network_session_if, open_network_session};
    use std::sync::{Arc, Barrier};

    const WORKERS: usize = 4;
    const ROUNDS: usize = 20;

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().to_path_buf();
    let name = "concurrent-open-close";
    let config = off_mode_config(name);
    let sockets = crate::actions::ctl::network_socket_paths(&root, name);
    let barrier = Arc::new(Barrier::new(WORKERS + 1));
    let mut workers = Vec::new();
    for worker in 0..WORKERS {
        let root = root.clone();
        let name = name.to_owned();
        let config = config.clone();
        let barrier = Arc::clone(&barrier);
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            for round in 0..ROUNDS {
                if (worker + round) % 2 == 0 {
                    if let Ok(token) = open_network_session(&root, &name, &config) {
                        close_network_session_if(&name, token);
                    }
                } else {
                    close_network_session(&name);
                }
            }
        }));
    }
    barrier.wait();
    for worker in workers {
        worker.join().expect("worker thread");
    }
    close_network_session(name);
    assert!(
        !listener_accepts(&sockets.mgmt_out),
        "no output listener survives the final close"
    );
    assert!(
        !listener_accepts(&sockets.mgmt_in),
        "no input listener survives the final close"
    );
    assert_eq!(current_generation(name), None);
}
