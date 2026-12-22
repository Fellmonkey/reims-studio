//! Automated UI-state tests for the dashboard's VM status badge.
//!
//! The dashboard is a pure `fn(&Studio, &Theme)`, so the badge text and its
//! enabled actions can be asserted without opening a window. These tests drive
//! the real `update` reducer through the same `Tick` sequence the GUI sends,
//! which is what used to flip "running" to "stopped" under a live QEMU.

use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

use reims_core::prelude::VmConfig;

use crate::test_support::boot_with_root;
use crate::ui::screens::dashboard;
use crate::{Message, Stage, Studio, update, vm_is_running};

fn dashboard_studio(root: &Path) -> Studio {
    let mut studio = boot_with_root(root);
    studio.stage = Stage::Dashboard;
    studio
}

fn start_vm(studio: &mut Studio) {
    let config = VmConfig::new(studio.vm.name.clone());
    let _ = update(studio, Message::VmStarted(Ok(config)));
    // Ticks are synthetic, so put the start in the past to cross the wall-clock
    // grace without sleeping through real seconds in every test.
    studio.vm.started_at = Some(Instant::now() - Duration::from_secs(3));
}

fn tick(studio: &mut Studio, count: u64) {
    for _ in 0..count {
        let _ = update(studio, Message::Tick);
    }
}

#[test]
fn a_live_qemu_keeps_the_running_badge_for_the_whole_session() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = dashboard_studio(directory.path());
    start_vm(&mut studio);
    studio.vm.liveness_override = Some(true);

    // Ten seconds of 250 ms UI ticks: the old TCP-only probe failed every
    // two seconds and turned a running VM into "stopped" on the first one.
    tick(&mut studio, 40);
    assert!(studio.vm.launched);
    assert_eq!(
        dashboard::state(
            &studio,
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .0,
        "running"
    );
    let actions = dashboard::actions(&studio);
    assert!(actions.stop && actions.status);
    assert!(!actions.start && !actions.snapshot);
}

#[test]
fn a_single_missed_probe_does_not_flip_the_badge() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = dashboard_studio(directory.path());
    start_vm(&mut studio);
    studio.vm.liveness_override = Some(true);
    tick(&mut studio, 8);
    assert_eq!(
        dashboard::state(
            &studio,
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .0,
        "running"
    );

    // One failed check after the grace period is a probe hiccup, not a crash.
    studio.vm.liveness_override = Some(false);
    tick(&mut studio, 8);
    assert!(studio.vm.launched, "first miss must not stop the VM");
    assert_eq!(
        dashboard::state(
            &studio,
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .0,
        "running"
    );

    // The next consecutive miss is the real "QEMU is gone" signal.
    tick(&mut studio, 8);
    assert!(!studio.vm.launched);
    assert_eq!(
        dashboard::state(
            &studio,
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .0,
        "stopped"
    );
    let actions = dashboard::actions(&studio);
    assert!(actions.start && actions.snapshot);
    assert!(!actions.stop && !actions.status);
}

#[test]
fn lifecycle_work_explains_a_missing_pid_and_suppresses_the_miss() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = dashboard_studio(directory.path());
    start_vm(&mut studio);
    studio.vm.liveness_override = Some(false);

    // Our own restart in flight: QEMU is briefly gone between stop and
    // start, which must not count as liveness misses.
    studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Restart));
    tick(&mut studio, 16);
    assert!(studio.vm.launched, "pending restart must suppress misses");
    assert_eq!(studio.vm.liveness_misses, 0);

    // A pipe (CLI) lifecycle operation in flight explains it the same way.
    studio.pending_action = None;
    studio.pipe.op_inflight = 1;
    tick(&mut studio, 16);
    assert!(studio.vm.launched, "pipe op_inflight must suppress misses");
    assert_eq!(studio.vm.liveness_misses, 0);

    // Once nothing is in flight, the dead pid is a real stop again.
    studio.pipe.op_inflight = 0;
    tick(&mut studio, 16);
    assert!(!studio.vm.launched);
}

#[test]
fn the_start_grace_ignores_early_misses_while_qemu_spawns() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = dashboard_studio(directory.path());
    start_vm(&mut studio);
    studio.vm.started_at = Some(Instant::now());
    studio.vm.liveness_override = Some(false);
    // Two ticks (500 ms) are inside the grace period; no miss is counted yet.
    tick(&mut studio, 2);
    assert!(studio.vm.launched);
    assert_eq!(studio.vm.liveness_misses, 0);
}

#[test]
fn a_dead_pidfile_does_not_make_a_bare_tcp_listener_a_running_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = dashboard_studio(directory.path());
    let pid_file =
        crate::actions::ctl::ctl_vm_dir(directory.path(), &studio.vm.name).join("qemu.pid");
    std::fs::create_dir_all(pid_file.parent().expect("vm dir")).expect("create vm dir");
    // A pid no process can own: the pidfile must not be trusted on its own,
    // but it still owns the liveness answer - a bare listener on the QMP port
    // is not a running VM either (the probe requires QEMU's greeting).
    std::fs::write(&pid_file, "4294967295").expect("write stale pidfile");

    let listener = TcpListener::bind("127.0.0.1:0").expect("tcp listener");
    studio.form.qmp_port = listener.local_addr().expect("address").port().to_string();
    assert!(
        !vm_is_running(&studio),
        "neither a stale pidfile nor a greeting-less listener is a running VM"
    );
    drop(listener);
    assert!(!vm_is_running(&studio), "a closed port means no QMP");
}
