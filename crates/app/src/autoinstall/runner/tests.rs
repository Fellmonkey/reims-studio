use super::checkpoint::unix_from_iso;
use super::{
    Checkpoint, Clock, ControlFlags, DiskGrowthProbe, FinishAction, FrameSource, InputSink,
    RunStatus, Runner, RunnerConfig, Stage, install_fetch_line, install_script, iso_from_unix,
    resume_stage,
};
use crate::screen::RgbaFrame;
use reims_core::contracts::{AutoInstallConfig, NetworkMode};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// --- synthetic frames -------------------------------------------------

fn rgb(r: u8, g: u8, b: u8) -> [u8; 4] {
    [r, g, b, 255]
}

fn solid(color: [u8; 4]) -> RgbaFrame {
    let mut pixels = Vec::with_capacity(200 * 100 * 4);
    for _ in 0..200 * 100 {
        pixels.extend_from_slice(&color);
    }
    RgbaFrame {
        width: 200,
        height: 100,
        pixels,
    }
}

fn rect(frame: &mut RgbaFrame, x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 4]) {
    for y in y0..y1 {
        for x in x0..x1 {
            let index = ((y * frame.width + x) * 4) as usize;
            frame.pixels[index..index + 4].copy_from_slice(&color);
        }
    }
}

fn apple() -> RgbaFrame {
    let mut frame = solid(rgb(0, 0, 0));
    rect(&mut frame, 85, 40, 115, 60, rgb(255, 255, 255));
    rect(&mut frame, 60, 62, 140, 66, rgb(255, 255, 255));
    frame
}

fn light() -> RgbaFrame {
    solid(rgb(235, 235, 235))
}

/// Setup Assistant chrome: blue gradient field, big white card.
fn setup_assistant() -> RgbaFrame {
    let mut frame = solid(rgb(8, 96, 184));
    rect(&mut frame, 40, 15, 160, 85, rgb(245, 245, 245));
    frame
}

fn blank() -> RgbaFrame {
    solid(rgb(0, 0, 0))
}

fn grey() -> RgbaFrame {
    solid(rgb(128, 128, 128))
}

/// Half light: still classifies LightWindow, but inverting it gives a
/// maximal frame diff (for the no-reboot guard test's moving screen).
fn half(inverted: bool) -> RgbaFrame {
    let mut frame = solid(rgb(235, 235, 235));
    if inverted {
        rect(&mut frame, 100, 0, 200, 100, rgb(0, 0, 0));
    } else {
        rect(&mut frame, 0, 0, 100, 100, rgb(0, 0, 0));
    }
    frame
}

// --- fakes ------------------------------------------------------------

struct VecSource {
    frames: VecDeque<RgbaFrame>,
    last: Option<RgbaFrame>,
    cancel_after: Option<(usize, Arc<std::sync::atomic::AtomicBool>)>,
    seen: usize,
}

impl VecSource {
    fn new(frames: Vec<RgbaFrame>) -> Self {
        Self {
            frames: frames.into(),
            last: None,
            cancel_after: None,
            seen: 0,
        }
    }
}

impl FrameSource for VecSource {
    fn next_frame(&mut self) -> Result<RgbaFrame, String> {
        self.seen += 1;
        if let Some((at, flag)) = &self.cancel_after
            && self.seen >= *at
        {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(frame) = self.frames.pop_front() {
            self.last = Some(frame.clone());
            Ok(frame)
        } else if let Some(frame) = &self.last {
            Ok(frame.clone())
        } else {
            Err(String::from("no frames queued"))
        }
    }
}

#[derive(Clone, Default)]
struct RecordingSink {
    events: Arc<Mutex<Vec<String>>>,
}

impl InputSink for RecordingSink {
    fn press_keys(&mut self, keys: &[&str]) -> Result<(), String> {
        self.events
            .lock()
            .expect("events")
            .push(format!("keys:{}", keys.join("+")));
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.events
            .lock()
            .expect("events")
            .push(format!("type:{text}"));
        Ok(())
    }

    fn click(&mut self, x_norm: f64, y_norm: f64) -> Result<(), String> {
        self.events
            .lock()
            .expect("events")
            .push(format!("click:{x_norm:.2},{y_norm:.2}"));
        Ok(())
    }
}

struct FakeDisk {
    values: Arc<Mutex<VecDeque<u64>>>,
    last: Arc<Mutex<Option<u64>>>,
}

impl FakeDisk {
    fn seq(values: &[u64]) -> Self {
        Self {
            values: Arc::new(Mutex::new(values.iter().copied().collect())),
            last: Arc::new(Mutex::new(None)),
        }
    }

    fn constant(bytes: u64) -> Self {
        Self::seq(&[bytes])
    }
}

impl DiskGrowthProbe for FakeDisk {
    fn actual_bytes(&mut self) -> Option<u64> {
        let mut queue = self.values.lock().expect("disk queue");
        if let Some(value) = queue.pop_front() {
            *self.last.lock().expect("disk last") = Some(value);
            Some(value)
        } else {
            *self.last.lock().expect("disk last")
        }
    }
}

struct FakeFinish {
    calls: Arc<AtomicUsize>,
}

impl FinishAction for FakeFinish {
    fn finish(&mut self) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn restart(&mut self) -> Result<(), String> {
        Ok(())
    }
}

struct FakeClock {
    now: Arc<Mutex<i64>>,
}

impl Clock for FakeClock {
    fn now_unix(&self) -> i64 {
        *self.now.lock().expect("clock")
    }

    fn sleep(&self, duration: Duration) {
        let mut now = self.now.lock().expect("clock");
        *now += i64::try_from(duration.as_secs()).unwrap_or(i64::MAX);
    }
}

struct Harness {
    runner: Runner,
    events: Arc<Mutex<Vec<String>>>,
    finish_calls: Arc<AtomicUsize>,
    dir: tempfile::TempDir,
}

fn harness(
    frames: Vec<RgbaFrame>,
    disk: FakeDisk,
    limits: RunnerConfig,
    config: AutoInstallConfig,
) -> Harness {
    let dir = tempfile::tempdir().expect("temp dir");
    let events = Arc::new(Mutex::new(Vec::new()));
    let finish_calls = Arc::new(AtomicUsize::new(0));
    let now = Arc::new(Mutex::new(1_700_000_000));
    let runner = Runner::new(
        Box::new(VecSource::new(frames)),
        Box::new(RecordingSink {
            events: Arc::clone(&events),
        }),
        Box::new(disk),
        Box::new(FakeFinish {
            calls: Arc::clone(&finish_calls),
        }),
        Box::new(FakeClock {
            now: Arc::clone(&now),
        }),
        Box::new(crate::autoinstall::ocr::NoneEngine),
        config,
        limits,
        ControlFlags::new(),
        None,
        dir.path().join("autoinstall.json"),
    );
    Harness {
        runner,
        events,
        finish_calls,
        dir,
    }
}

/// A runner over empty seams at an explicit checkpoint path/clock,
/// for the persist-throttle and save-failure tests below.
fn manual_runner(
    checkpoint_path: PathBuf,
    now: Arc<Mutex<i64>>,
    sink: Option<Arc<Mutex<crate::autoinstall::StatusView>>>,
    config: AutoInstallConfig,
) -> Runner {
    Runner::new(
        Box::new(VecSource::new(vec![])),
        Box::new(RecordingSink {
            events: Arc::new(Mutex::new(Vec::new())),
        }),
        Box::new(FakeDisk::constant(1000)),
        Box::new(FakeFinish {
            calls: Arc::new(AtomicUsize::new(0)),
        }),
        Box::new(FakeClock { now }),
        Box::new(crate::autoinstall::ocr::NoneEngine),
        config,
        fast_limits(),
        ControlFlags::new(),
        sink,
        checkpoint_path,
    )
}

fn fast_limits() -> RunnerConfig {
    RunnerConfig {
        poll_interval: Duration::from_secs(5),
        boot_max_polls: 50,
        unknown_polls: 3,
        install_max_polls: 50,
        stall_polls: 40,
        settle_polls: 2,
        stable_polls: 2,
        terminal_settle_polls: 20,
        terminal_confirm_polls: 1,
        provision_max_polls: 200,
        provision_image: true,
        provision_account: true,
        provision_tools: true,
        bridge_port: 8080,
        network_mode: NetworkMode::Nat,
        error_max: 12,
        disk_growth_min_bytes: 100,
        frame_diff_epsilon: 0.5,
    }
}

// --- tests ------------------------------------------------------------

#[test]
fn iso_timestamps_round_trip() {
    assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso_from_unix(1_700_000_000), "2023-11-14T22:13:20Z");
    for secs in [0, 86_399, 1_700_000_000, 1_796_428_531] {
        assert_eq!(unix_from_iso(&iso_from_unix(secs)), Some(secs), "{secs}");
    }
    assert_eq!(unix_from_iso("not a timestamp"), None);
    assert_eq!(unix_from_iso("2023-13-01T00:00:00Z"), None);
}

#[test]
fn checkpoint_round_trips_through_disk() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("vms/mac/autoinstall.json");
    let mut checkpoint = Checkpoint::new(Stage::InstallWait, "2026-12-13T10:00:00Z");
    checkpoint.message = String::from("install running");
    checkpoint.finish_done = true;
    checkpoint.save(&path).expect("save");
    let loaded = Checkpoint::load(&path).expect("load");
    assert_eq!(loaded, checkpoint);
    // The folder was created for the write.
    assert!(path.is_file());
}

#[test]
fn resume_stage_reorients_stale_and_finished_runs() {
    let now = 1_700_000_000;
    let mut checkpoint = Checkpoint::new(Stage::InstallWait, &iso_from_unix(now));
    assert_eq!(resume_stage(&checkpoint, now), Stage::InstallWait);
    // Untouched for three hours: stale, restart at recovery.
    assert_eq!(
        resume_stage(&checkpoint, now + 3 * 3600),
        Stage::BootRecovery
    );
    // A finished run never re-runs the finish action.
    checkpoint.finish_done = true;
    assert_eq!(
        resume_stage(&checkpoint, now + 3 * 3600),
        Stage::SetupAssistant
    );
    // Terminal stages stay.
    let done = Checkpoint::new(Stage::Completed, &iso_from_unix(now));
    assert_eq!(resume_stage(&done, now), Stage::Completed);
    // An explicit respawn after cancel/failure starts over: the
    // worker only respawns on Start/Resume, never automatically.
    let stopped = Checkpoint::new(Stage::Stopped, &iso_from_unix(now));
    assert_eq!(resume_stage(&stopped, now), Stage::Preflight);
    let failed = Checkpoint::new(Stage::Failed, &iso_from_unix(now));
    assert_eq!(resume_stage(&failed, now), Stage::Preflight);
}

#[test]
fn happy_path_records_the_expected_input_sequence() {
    let frames = vec![
        apple(),           // boot: Apple screen
        light(),           // Recovery language screen -> Enter
        light(),           // utilities settling (1)
        light(),           // utilities settling (2)
        light(),           // utilities settled -> chord
        blank(),           // terminal window opens (frame changes)
        blank(),           // installer reboot signal
        apple(),           // installer booting
        light(),           // installer UI
        blank(),           // second reboot (into the installed system)
        setup_assistant(), // Setup Assistant
        setup_assistant(), // settled (2 consecutive)
    ];
    // Baseline at wait start, then steady growth past the threshold.
    let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
    let mut harness = harness(
        frames,
        disk,
        fast_limits(),
        AutoInstallConfig::recovery_only(),
    );
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::SetupAssistant,
        "{:?}",
        harness.runner.checkpoint()
    );
    let checkpoint = harness.runner.checkpoint();
    assert_eq!(checkpoint.status, RunStatus::Paused);
    assert_eq!(checkpoint.pause_reason.as_deref(), Some("needs_user_setup"));
    assert!(checkpoint.finish_done);
    assert_eq!(
        harness.finish_calls.load(Ordering::Relaxed),
        1,
        "finish runs once"
    );

    let events = harness.events.lock().expect("events").clone();
    // ret, chord, type, ret — then the provision detour's picker
    // ESC and its three unconfirmed terminal chords (the fake
    // source only repeats the last frame, so the terminal never
    // "opens" there and the detour falls back to the finish).
    assert_eq!(events.len(), 8, "{events:?}");
    assert!(!checkpoint.provision_done);
    assert_eq!(
        events[0], "keys:ret",
        "language screen confirmed with Enter"
    );
    assert_eq!(events[1], "keys:shift+meta_l+t", "Recovery terminal chord");
    let typed = events[2].strip_prefix("type:").expect("typed fetch line");
    assert!(typed.contains("curl -fsS"), "{typed}");
    assert!(typed.contains("10.0.2.2:8080/reims-install"), "{typed}");
    assert!(typed.contains("sh /tmp/reims-install.sh"), "{typed}");
    assert!(
        !typed.contains("eraseDisk"),
        "the script body is fetched, not typed: {typed}"
    );
    assert_eq!(events[3], "keys:ret", "script executed");

    // The checkpoint file on disk matches the final in-memory record.
    let path: PathBuf = harness.dir.path().join("autoinstall.json");
    let loaded = Checkpoint::load(&path).expect("checkpoint file");
    assert_eq!(loaded, *checkpoint);
}

/// Frames that reach the provision detour and open its Recovery terminal.
fn provision_boot_frames() -> Vec<RgbaFrame> {
    // OC picker shape: black field, bright icon row, no bar.
    let mut picker = solid(rgb(0, 0, 0));
    for x0 in [55, 85, 115, 140] {
        rect(&mut picker, x0, 40, x0 + 14, 52, rgb(200, 200, 200));
    }
    // Recovery language chooser shape: dark card, accent row.
    let mut language = solid(rgb(10, 10, 10));
    rect(&mut language, 80, 40, 120, 50, rgb(0, 122, 255));
    vec![
        apple(),
        light(), // language -> Enter
        light(),
        light(),
        light(), // settled utilities -> chord
        blank(), // terminal opens
        blank(), // installer reboot signal
        apple(),
        light(), // installer UI (must NOT count as finished)
        blank(), // second reboot
        setup_assistant(),
        setup_assistant(), // settle -> ProvisionBoot
        picker,
        language,
        light(), // utilities settling (1)
        light(), // (2)
        light(), // settled -> chord
        blank(), // terminal opens
        blank(),
        blank(),
        blank(),
        blank(),
        blank(),
        blank(),
    ]
}

#[test]
fn provision_boot_runs_the_offline_script_before_finish() {
    let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
    let mut harness = harness(
        provision_boot_frames(),
        disk,
        fast_limits(),
        AutoInstallConfig::recovery_only(),
    );
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::SetupAssistant,
        "{:?}",
        harness.runner.checkpoint()
    );
    let checkpoint = harness.runner.checkpoint();
    assert!(
        checkpoint.provision_done,
        "provision ran once: {checkpoint:?}"
    );
    assert!(checkpoint.finish_done);
    assert_eq!(
        harness.finish_calls.load(Ordering::Relaxed),
        1,
        "finish runs once"
    );
    let events = harness.events.lock().expect("events").clone();
    assert!(
        events
            .iter()
            .any(|event| event == "type:sh /Volumes/REIMSPROV/provision-offline.sh"),
        "provision script typed in Recovery: {events:?}"
    );
    assert!(
        events.iter().any(|event| event == "keys:esc"),
        "picker shown with ESC: {events:?}"
    );
    assert!(
        events.iter().any(|event| event == "keys:right"),
        "Recovery entry selected: {events:?}"
    );
}

#[test]
fn no_provision_image_skips_the_provision_detour() {
    let frames = vec![
        apple(),
        light(),
        light(),
        light(),
        light(),
        blank(),
        blank(),
        apple(),
        light(),
        blank(),
        setup_assistant(),
        setup_assistant(),
    ];
    let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
    let mut limits = fast_limits();
    limits.provision_image = false;
    let mut harness = harness(frames, disk, limits, AutoInstallConfig::recovery_only());
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::SetupAssistant,
        "{:?}",
        harness.runner.checkpoint()
    );
    let checkpoint = harness.runner.checkpoint();
    assert!(!checkpoint.provision_done);
    assert!(checkpoint.finish_done);
    let events = harness.events.lock().expect("events").clone();
    assert!(
        !events.iter().any(|event| event.contains("REIMSPROV")),
        "no missing REIMSPROV script is typed: {events:?}"
    );
}

#[test]
fn tools_only_provision_boot_reports_guest_tools() {
    let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
    let mut limits = fast_limits();
    limits.provision_account = false;
    let mut harness = harness(
        provision_boot_frames(),
        disk,
        limits,
        AutoInstallConfig::recovery_only(),
    );
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::SetupAssistant,
        "{:?}",
        harness.runner.checkpoint()
    );
    let checkpoint = harness.runner.checkpoint();
    assert!(checkpoint.provision_done);
    assert!(checkpoint.finish_done);
    assert_eq!(
        checkpoint.message,
        "install finished; guest tools installed; complete Setup Assistant by hand"
    );
    let events = harness.events.lock().expect("events").clone();
    assert!(
        events
            .iter()
            .any(|event| event == "type:sh /Volumes/REIMSPROV/provision-offline.sh"),
        "offline stub typed: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event == "type:sh /Volumes/REIMSPROV/provision-tools.sh"),
        "root daemon script typed: {events:?}"
    );
}

#[test]
fn account_only_image_skips_the_missing_tools_script() {
    let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
    let mut limits = fast_limits();
    limits.provision_tools = false;
    let mut harness = harness(
        provision_boot_frames(),
        disk,
        limits,
        AutoInstallConfig::recovery_only(),
    );
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::SetupAssistant,
        "{:?}",
        harness.runner.checkpoint()
    );
    let checkpoint = harness.runner.checkpoint();
    assert!(checkpoint.provision_done);
    assert!(checkpoint.finish_done);
    assert_eq!(
        checkpoint.message,
        "install finished and provisioned; sign in with the created account"
    );
    let events = harness.events.lock().expect("events").clone();
    assert!(
        events
            .iter()
            .any(|event| event == "type:sh /Volumes/REIMSPROV/provision-offline.sh"),
        "account provisioning script typed: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.contains("provision-tools.sh")),
        "no missing tools script is typed: {events:?}"
    );
}

#[test]
fn terminal_chord_retries_until_the_screen_changes() {
    // The first chord lands on a still-unfocused utilities window
    // (frame unchanged); the retry opens the terminal. The script
    // must be typed only after the change confirms focus.
    let frames = vec![
        apple(),
        light(), // language -> Enter
        light(),
        light(),
        light(), // settled utilities
        light(), // first chord missed: still utilities
        blank(), // second chord: terminal window
        blank(),
        apple(),
        light(),
        blank(),
        setup_assistant(),
        setup_assistant(),
    ];
    let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
    let mut harness = harness(
        frames,
        disk,
        fast_limits(),
        AutoInstallConfig::recovery_only(),
    );
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::SetupAssistant,
        "{:?}",
        harness.runner.checkpoint()
    );
    let events = harness.events.lock().expect("events").clone();
    assert_eq!(events[0], "keys:ret");
    assert_eq!(events[1], "keys:shift+meta_l+t", "first chord");
    assert_eq!(events[2], "keys:shift+meta_l+t", "retry chord");
    assert!(
        events[3].starts_with("type:"),
        "script typed only after the change: {events:?}"
    );
    assert_eq!(events[4], "keys:ret", "script executed");
}

#[test]
fn install_fetch_line_dials_the_portal_with_retries() {
    let line = install_fetch_line(18080, NetworkMode::Nat);
    assert!(line.contains("10.0.2.2:18080/reims-install"), "{line}");
    assert!(line.contains("seq 1 10"), "{line}");
    assert!(line.contains("sleep 3"), "{line}");
    assert!(
        line.contains("curl -fsS -m 10 -o /tmp/reims-install.sh"),
        "per-attempt timeout so a stale first guestfwd connection retries instead of hanging: {line}"
    );
    for mode in [NetworkMode::Bridge, NetworkMode::Off] {
        let line = install_fetch_line(18080, mode);
        assert!(
            line.contains("10.222.0.2:18080/reims-install"),
            "{mode:?}: {line}"
        );
    }
}

#[test]
fn install_script_names_the_erased_volume_and_the_installer() {
    let script = install_script();
    assert!(
        script.contains("diskutil list internal physical"),
        "{script}"
    );
    assert!(script.contains("startosinstall"), "{script}");
    // No password, no interactive prompt: the script is fully typed.
    assert!(!script.contains("password"), "{script}");
}

#[test]
fn no_reboot_signal_never_finishes_the_install() {
    let frames = vec![
        apple(),
        light(),
        light(),
        light(),
        light(),
        blank(),
        half(false),
        half(true),
        half(false),
        half(true),
        half(false),
        half(true),
        half(false),
    ];
    let mut limits = fast_limits();
    limits.install_max_polls = 6;
    let disk = FakeDisk::seq(&[1000, 5000, 9000, 20_000, 30_000, 40_000, 50_000]);
    let mut harness = harness(frames, disk, limits, AutoInstallConfig::recovery_only());
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::PausedForUser,
        "{:?}",
        harness.runner.checkpoint()
    );
    assert_eq!(
        harness.runner.checkpoint().pause_reason.as_deref(),
        Some("install_timeout")
    );
    assert_eq!(
        harness.finish_calls.load(Ordering::Relaxed),
        0,
        "never finished"
    );
    assert!(!harness.runner.checkpoint().finish_done);
}

#[test]
fn stalled_install_pauses_for_the_user() {
    let frames = vec![
        apple(),
        light(),
        light(),
        light(),
        light(),
        blank(),
        blank(),
        light(),
        light(),
        light(),
        light(),
    ];
    let mut limits = fast_limits();
    limits.stall_polls = 3;
    let disk = FakeDisk::constant(1000);
    let mut harness = harness(frames, disk, limits, AutoInstallConfig::recovery_only());
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::PausedForUser,
        "{:?}",
        harness.runner.checkpoint()
    );
    assert_eq!(
        harness.runner.checkpoint().pause_reason.as_deref(),
        Some("install_stalled")
    );
    assert_eq!(harness.finish_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn unknown_boot_screen_pauses_without_touching_input() {
    let mut limits = fast_limits();
    limits.unknown_polls = 3;
    let frames = vec![grey(), grey(), grey(), grey()];
    let mut harness = harness(
        frames,
        FakeDisk::constant(1000),
        limits,
        AutoInstallConfig::recovery_only(),
    );
    let stage = harness.runner.run();
    assert_eq!(
        stage,
        Stage::PausedForUser,
        "{:?}",
        harness.runner.checkpoint()
    );
    assert_eq!(
        harness.runner.checkpoint().pause_reason.as_deref(),
        Some("unknown_boot_screen")
    );
    assert!(
        harness.events.lock().expect("events").is_empty(),
        "no blind keys"
    );
}

#[test]
fn unaccepted_sla_pauses_at_preflight() {
    let mut config = AutoInstallConfig::recovery_only();
    config.sla_accepted = false;
    let mut harness = harness(vec![], FakeDisk::constant(1000), fast_limits(), config);
    let stage = harness.runner.run();
    assert_eq!(stage, Stage::PausedForUser);
    assert_eq!(
        harness.runner.checkpoint().pause_reason.as_deref(),
        Some("sla_not_accepted")
    );
    assert!(harness.events.lock().expect("events").is_empty());
}

#[test]
fn finished_checkpoint_resumes_without_running_finish_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("autoinstall.json");
    let now_iso = iso_from_unix(1_700_000_000);
    let mut checkpoint = Checkpoint::new(Stage::FinishInstall, &now_iso);
    checkpoint.finish_done = true;
    checkpoint.save(&path).expect("seed checkpoint");
    let events = Arc::new(Mutex::new(Vec::new()));
    let finish_calls = Arc::new(AtomicUsize::new(0));
    let mut runner = Runner::new(
        Box::new(VecSource::new(vec![])),
        Box::new(RecordingSink {
            events: Arc::clone(&events),
        }),
        Box::new(FakeDisk::constant(1000)),
        Box::new(FakeFinish {
            calls: Arc::clone(&finish_calls),
        }),
        Box::new(FakeClock {
            now: Arc::new(Mutex::new(1_700_000_000)),
        }),
        Box::new(crate::autoinstall::ocr::NoneEngine),
        AutoInstallConfig::recovery_only(),
        fast_limits(),
        ControlFlags::new(),
        None,
        path,
    );
    assert_eq!(runner.run(), Stage::SetupAssistant);
    assert_eq!(
        finish_calls.load(Ordering::Relaxed),
        0,
        "finish is idempotent"
    );
    assert!(events.lock().expect("events").is_empty());
    assert!(runner.checkpoint().finish_done);
}

#[test]
fn cancel_stops_the_run_between_polls() {
    let dir = tempfile::tempdir().expect("temp dir");
    let control = ControlFlags::new();
    let cancel_flag = control.cancel_flag();
    let mut source = VecSource::new(vec![apple(), apple(), apple(), apple()]);
    source.cancel_after = Some((2, cancel_flag));
    let mut runner = Runner::new(
        Box::new(source),
        Box::new(RecordingSink::default()),
        Box::new(FakeDisk::constant(1000)),
        Box::new(FakeFinish {
            calls: Arc::new(AtomicUsize::new(0)),
        }),
        Box::new(FakeClock {
            now: Arc::new(Mutex::new(1_700_000_000)),
        }),
        Box::new(crate::autoinstall::ocr::NoneEngine),
        AutoInstallConfig::recovery_only(),
        fast_limits(),
        control,
        None,
        dir.path().join("autoinstall.json"),
    );
    assert_eq!(runner.run(), Stage::Stopped);
    assert_eq!(runner.checkpoint().status, RunStatus::Stopped);
}

#[test]
fn beat_publishes_every_time_but_writes_the_checkpoint_at_most_once_a_minute() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("autoinstall.json");
    let now = Arc::new(Mutex::new(1_700_000_000_i64));
    let sink = Arc::new(Mutex::new(crate::autoinstall::StatusView::idle()));
    let mut runner = manual_runner(
        path.clone(),
        Arc::clone(&now),
        Some(Arc::clone(&sink)),
        AutoInstallConfig::recovery_only(),
    );

    runner.beat("first beat");
    assert_eq!(
        Checkpoint::load(&path).expect("checkpoint").message,
        "first beat"
    );
    assert_eq!(
        sink.lock().expect("sink").message,
        "first beat",
        "the view publishes on the first beat"
    );

    // Same clock instant: the view moves, the file does not.
    runner.beat("second beat");
    assert_eq!(
        sink.lock().expect("sink").message,
        "second beat",
        "the view publishes on every beat"
    );
    assert_eq!(
        Checkpoint::load(&path).expect("checkpoint").message,
        "first beat",
        "a beat inside the minute must not rewrite the checkpoint"
    );

    // Past the throttle horizon the file catches up.
    *now.lock().expect("clock") += super::CHECKPOINT_WRITE_INTERVAL_SECS + 1;
    runner.beat("third beat");
    assert_eq!(
        Checkpoint::load(&path).expect("checkpoint").message,
        "third beat"
    );
}

#[test]
fn checkpoint_save_failure_surfaces_once_in_the_status_view() {
    let dir = tempfile::tempdir().expect("temp dir");
    // A regular file where the checkpoint folder must be created:
    // every save fails.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"not a folder").expect("blocker file");
    let path = blocker.join("autoinstall.json");
    let now = Arc::new(Mutex::new(1_700_000_000_i64));
    let sink = Arc::new(Mutex::new(crate::autoinstall::StatusView::idle()));
    let mut config = AutoInstallConfig::recovery_only();
    config.sla_accepted = false;
    let mut runner = manual_runner(path, Arc::clone(&now), Some(Arc::clone(&sink)), config);

    // The preflight pause force-persists; the failure is reported in
    // the view instead of being swallowed.
    assert_eq!(runner.run(), Stage::PausedForUser);
    let message = sink.lock().expect("sink").message.clone();
    assert!(
        message.contains("checkpoint save failed"),
        "the save failure must surface in the status view: {message}"
    );
    assert_eq!(
        sink.lock().expect("sink").stage,
        Stage::PausedForUser,
        "in-memory state still published despite the failed write"
    );

    // The next beat must not repeat the warning.
    runner.beat("still paused");
    assert_eq!(
        sink.lock().expect("sink").message,
        "still paused",
        "the save failure is reported once, not on every beat"
    );
}
