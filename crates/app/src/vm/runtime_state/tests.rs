use super::{
    Adoption, VmRuntimeRecord, clear, load, lock_runtime, probe, record_bridge_port,
    record_started, recorded_bridge_port_with, runtime_path, write,
};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn fixture(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    std::fs::create_dir_all(root.join("vms").join(name)).expect("vm dir");
    (directory, root)
}

fn write_pidfile(root: &Path, name: &str, pid: u32) {
    let dir = crate::actions::ctl::ctl_vm_dir(root, name);
    std::fs::create_dir_all(&dir).expect("ctl dir");
    std::fs::write(dir.join("qemu.pid"), pid.to_string()).expect("pidfile");
}

fn record(pid: u32, engine_id: &str, bridge_port: Option<u16>) -> VmRuntimeRecord {
    VmRuntimeRecord {
        schema_version: 1,
        pid,
        started_unix: super::process_created_unix(pid).unwrap_or(1_700_000_000),
        bridge_port,
        engine_id: engine_id.to_owned(),
    }
}

fn probe_injected(
    root: &Path,
    name: &str,
    engine: Option<&str>,
    alive: &dyn Fn(u32) -> bool,
) -> Adoption {
    probe(root, name, engine, alive, &super::process_created_unix)
}

/// The state-file fixture is adopted: a live pid that is the pidfile's,
/// a matching start time and the expected engine restore the bridge port
/// and a backdated start instant; the record survives for the next probe.
#[test]
fn adopts_a_live_record_for_the_expected_engine() {
    let (_dir, root) = fixture("vm");
    // The test process stands in for QEMU so the OS reports a real
    // creation time; liveness itself is injected.
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    write(&root, "vm", &record(pid, "engine-a", Some(8081))).expect("record");
    let adoption = probe_injected(&root, "vm", Some("engine-a"), &|candidate| candidate == pid);
    let Adoption::Adopted {
        started_at,
        bridge_port,
    } = adoption
    else {
        panic!("expected adoption, got {adoption:?}");
    };
    assert!(
        started_at <= Instant::now(),
        "uptime is backdated from the process creation time"
    );
    assert_eq!(bridge_port, Some(8081));
    assert!(runtime_path(&root, "vm").exists(), "the record survives");
}

/// A record whose pid is dead is removed and never adopted, even
/// though the engine matches.
#[test]
fn a_stale_pid_is_cleaned_up_not_adopted() {
    let (_dir, root) = fixture("vm");
    write(&root, "vm", &record(4242, "engine-a", Some(8081))).expect("record");
    assert_eq!(
        probe_injected(&root, "vm", Some("engine-a"), &|_pid| false),
        Adoption::StalePid
    );
    assert!(!runtime_path(&root, "vm").exists(), "stale record removed");
}

/// A record whose pid is alive but no longer the pidfile's process is
/// stale: the pid was reused (or reims-ctl started another QEMU).
#[test]
fn a_record_that_is_not_the_pidfiles_process_is_cleaned_up() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", 5252);
    write(&root, "vm", &record(pid, "engine-a", None)).expect("record");
    assert_eq!(
        probe_injected(&root, "vm", Some("engine-a"), &|candidate| candidate == pid),
        Adoption::StalePid
    );
    assert!(!runtime_path(&root, "vm").exists());
}

/// The recorded start time is an identity check: a live pid whose OS
/// creation time differs from the record belongs to another process
/// (pid reuse by another QEMU), so it is never adopted.
#[test]
fn a_reused_pid_with_a_different_creation_time_is_cleaned_up() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    let created = super::process_created_unix(pid).expect("test process creation time");
    let mut reused = record(pid, "engine-a", Some(8081));
    // A process an hour older (or younger) than the recorded one.
    reused.started_unix = created.saturating_sub(3600);
    write(&root, "vm", &reused).expect("record");
    assert_eq!(
        probe(
            &root,
            "vm",
            Some("engine-a"),
            &|candidate| candidate == pid,
            &|_| Some(created),
        ),
        Adoption::StalePid
    );
    assert!(!runtime_path(&root, "vm").exists());
}

/// A record from another engine is refused but kept: the live QEMU still
/// belongs to the recorded engine, and switching back must adopt it
/// instead of stranding the VM behind a one-way marker.
#[test]
fn a_mismatched_engine_id_is_refused_and_kept_for_a_switch_back() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    write(&root, "vm", &record(pid, "engine-a", Some(8081))).expect("record");
    assert_eq!(
        probe_injected(&root, "vm", Some("engine-b"), &|candidate| candidate == pid),
        Adoption::EngineMismatch
    );
    assert!(
        runtime_path(&root, "vm").exists(),
        "the record is kept, not deleted"
    );
    assert!(
        !root.join("vms/vm/runtime-refused.json").exists(),
        "no one-way refusal marker is written"
    );

    // The user switches back: the same record adopts again.
    assert!(matches!(
        probe_injected(&root, "vm", Some("engine-a"), &|candidate| candidate == pid),
        Adoption::Adopted { .. }
    ));

    // An unknown current engine cannot prove a match either.
    assert_eq!(
        probe_injected(&root, "vm", None, &|candidate| candidate == pid),
        Adoption::EngineMismatch
    );
}

/// No record keeps the legacy pidfile path available to the caller.
#[test]
fn no_record_falls_back_to_the_legacy_probe() {
    let (_dir, root) = fixture("vm");
    assert_eq!(
        probe_injected(&root, "vm", Some("engine-a"), &|_pid| true),
        Adoption::NoRecord
    );
}

/// A corrupt or newer-schema file refuses adoption and is left in place
/// for the launcher version that owns it: it must never silently re-enable
/// the unchecked pidfile path.
#[test]
fn unreadable_or_future_records_refuse_adoption_and_are_not_deleted() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    std::fs::write(runtime_path(&root, "vm"), b"not json").expect("corrupt");
    assert_eq!(load(&root, "vm"), None);
    let adoption = probe_injected(&root, "vm", Some("engine-a"), &|_| true);
    assert!(
        matches!(adoption, Adoption::Unreadable { .. }),
        "a corrupt record refuses instead of reading as no record: {adoption:?}"
    );
    assert!(runtime_path(&root, "vm").exists(), "corrupt file kept");
    // The live pidfile that a silent fallback would have adopted.
    assert_eq!(
        crate::vm::adopted_vm_started_at_with(&root, "vm", Some("engine-a"), &|_| true).started_at,
        None,
        "the legacy probe stays closed while an unreadable record exists"
    );

    let mut future = record(4242, "engine-a", None);
    future.schema_version = 99;
    write(&root, "vm", &future).expect("future record");
    assert_eq!(load(&root, "vm"), None);
    let adoption = probe_injected(&root, "vm", Some("engine-a"), &|_| true);
    assert!(
        matches!(adoption, Adoption::Unreadable { .. }),
        "a newer schema refuses too: {adoption:?}"
    );
    assert!(runtime_path(&root, "vm").exists(), "future file kept");
}

/// The bridge port is only trusted while the record still names the
/// pidfile's live process with its own start time; a stale record never
/// rebinds a new QEMU.
#[test]
fn the_recorded_bridge_port_needs_the_live_pidfile_pid() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    write(&root, "vm", &record(pid, "engine-a", Some(8081))).expect("record");
    assert_eq!(
        recorded_bridge_port_with(&root, "vm", &|candidate| candidate == pid, &|_| {
            super::process_created_unix(pid)
        }),
        Some(8081)
    );
    // Dead process: not trusted.
    assert_eq!(
        recorded_bridge_port_with(&root, "vm", &|_pid| false, &|_| None),
        None
    );
    // Pidfile now names another process (a restart outside this session).
    write_pidfile(&root, "vm", 5252);
    assert_eq!(
        recorded_bridge_port_with(&root, "vm", &|candidate| candidate == pid, &|_| {
            super::process_created_unix(pid)
        }),
        None
    );
    // Same pid, different creation time: a reused pid, not this record.
    write_pidfile(&root, "vm", pid);
    assert_eq!(
        recorded_bridge_port_with(&root, "vm", &|candidate| candidate == pid, &|_| {
            Some(1_700_000_000)
        }),
        None
    );
}

/// A successful start writes pid, engine, start time and a port slot;
/// the bridge start then fills the port, and clearing removes it.
#[test]
fn record_started_and_record_bridge_port_round_trip() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    record_started(&root, "vm", " engine-a ");
    let stored = load(&root, "vm").expect("record written");
    assert_eq!(stored.pid, pid);
    assert_eq!(stored.engine_id, "engine-a");
    assert_eq!(stored.bridge_port, None, "the bridge fills the port");
    assert_eq!(
        stored.started_unix,
        super::process_created_unix(pid).expect("creation time")
    );

    record_bridge_port(&root, "vm", 8081);
    assert_eq!(load(&root, "vm").expect("record").bridge_port, Some(8081));

    clear(&root, "vm");
    assert_eq!(load(&root, "vm"), None);
}

/// A record written by the previous schema (QMP and network-socket fields,
/// since dropped as write-only) still loads: unknown fields are ignored.
#[test]
fn older_records_with_extra_fields_still_load() {
    let (_dir, root) = fixture("vm");
    std::fs::write(
        runtime_path(&root, "vm"),
        br#"{
            "schema_version": 1,
            "pid": 4242,
            "engine_id": "engine-a",
            "qmp_socket": "/run/qmp.sock",
            "network_sockets": {
                "bridge": "/run/bridge.sock",
                "mgmt_out": "/run/mgmt-out.sock",
                "mgmt_in": "/run/mgmt-in.sock"
            },
            "bridge_port": 8081,
            "started_unix": 1700000000
        }"#,
    )
    .expect("legacy record");
    let stored = load(&root, "vm").expect("legacy record loads");
    assert_eq!(stored.pid, 4242);
    assert_eq!(stored.bridge_port, Some(8081));
    assert_eq!(stored.started_unix, 1_700_000_000);
}

/// A bridge-port update that is waiting for the lock must not resurrect a
/// record the probe deleted meanwhile: the read-modify-write happens only
/// after the lock is acquired.
#[test]
fn a_waiting_bridge_port_update_never_resurrects_a_deleted_record() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    write(&root, "vm", &record(pid, "engine-a", None)).expect("record");
    let held = lock_runtime(&root, "vm").expect("the test holds the lock");
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let update_root = root.clone();
    let update = std::thread::spawn(move || {
        started_tx.send(()).expect("signal start");
        record_bridge_port(&update_root, "vm", 9090);
        done_tx.send(()).expect("signal done");
    });
    started_rx.recv().expect("update thread started");
    assert!(
        done_rx.recv_timeout(Duration::from_millis(150)).is_err(),
        "the update waits for the record lock"
    );
    // The probe's clean-up runs under the same lock: delete the record
    // while the update is still waiting.
    std::fs::remove_file(runtime_path(&root, "vm")).expect("delete record");
    drop(held);
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("the update completes after the release");
    update.join().expect("join");
    assert_eq!(
        load(&root, "vm"),
        None,
        "the waiting update must not write the deleted record back"
    );
}

/// The probe itself waits for the lock before judging, so it cannot read a
/// half-updated record while another process writes one.
#[test]
fn a_probe_waits_for_the_record_lock_before_judging() {
    let (_dir, root) = fixture("vm");
    let pid = std::process::id();
    write_pidfile(&root, "vm", pid);
    write(&root, "vm", &record(pid, "engine-a", None)).expect("record");
    let held = lock_runtime(&root, "vm").expect("the test holds the lock");
    let (alive_tx, alive_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let probe_root = root.clone();
    let probing = std::thread::spawn(move || {
        let adoption = probe(
            &probe_root,
            "vm",
            Some("engine-a"),
            &|_pid| {
                let _ = alive_tx.send(());
                true
            },
            &super::process_created_unix,
        );
        done_tx.send(adoption).expect("send adoption");
    });
    assert!(
        alive_rx.recv_timeout(Duration::from_millis(150)).is_err(),
        "the probe waits for the lock before probing the process"
    );
    drop(held);
    let adoption = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("the probe completes after the release");
    assert!(matches!(adoption, Adoption::Adopted { .. }), "{adoption:?}");
    probing.join().expect("join");
}
