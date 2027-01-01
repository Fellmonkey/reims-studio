//! Graceful VM stop: bounded `reims-ctl stop --timeout` on engines that
//! advertise it, the legacy plain stop on older engines, and the launcher's
//! QMP `quit` as a last-resort fallback.

use std::process::{Child, Output};
use std::time::{Duration, Instant};

use crate::error::{AppError, AppResult};
use crate::output::{detail, stdout};

use super::lifecycle::QmpQuit;
use super::{CtlClient, wait_qemu_dead};

/// Exit code `reims-ctl stop` uses when it powered the VM off after its
/// timeout instead of a guest shutdown (0 is a guest shutdown, 1 a failed
/// stop, 2 a usage error).
const STOP_POWERED_OFF_CODE: i32 = 3;

/// Bounded timeout passed to `reims-ctl stop --timeout`: the launcher's stop
/// grace, not the tool's ninety-second default.
const STOP_TIMEOUT_SECS: u64 = 8;

/// Total wait before the launcher's own QMP `quit` fallback on an engine
/// that accepts `--timeout`: longer than [`STOP_TIMEOUT_SECS`] so the tool's
/// own timeout power-off completes first and the fallback neither races nor
/// duplicates it.
const STOP_TIMEOUT_WAIT: Duration = Duration::from_secs(15);

/// Wait before the QMP fallback on a legacy engine whose plain stop sends no
/// bounded stop request (the pre-timeout behavior).
const LEGACY_STOP_GRACE: Duration = Duration::from_secs(8);

/// Bound on reaping the stop child after the poll loop.
const STOP_REAP_TIMEOUT: Duration = Duration::from_secs(15);

/// Bound on waiting for QEMU to disappear after the tool or QMP quit stops it.
const STOP_QEMU_DEAD_WAIT: Duration = Duration::from_secs(5);

/// Outcome of a finished `reims-ctl stop` exit status. Exit 3 powered the VM
/// off unasked after the timeout: the VM is stopped, so it is not a failure;
/// every other non-zero status is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopStatus {
    ShutDown,
    PoweredOffUnasked,
    Failed,
}

impl StopStatus {
    fn from_code(code: Option<i32>) -> Self {
        match code {
            Some(0) => Self::ShutDown,
            Some(STOP_POWERED_OFF_CODE) => Self::PoweredOffUnasked,
            _ => Self::Failed,
        }
    }

    fn classify(status: &std::process::ExitStatus) -> Self {
        Self::from_code(status.code())
    }

    fn is_failure(self) -> bool {
        matches!(self, Self::Failed)
    }
}

/// Explicit stop budgets: production values live in the constants above;
/// tests pass short ones so no path waits the production budget.
#[derive(Debug, Clone, Copy)]
struct StopLimits {
    timeout_secs: u64,
    timeout_wait: Duration,
    legacy_grace: Duration,
}

impl StopLimits {
    const DEFAULT: Self = Self {
        timeout_secs: STOP_TIMEOUT_SECS,
        timeout_wait: STOP_TIMEOUT_WAIT,
        legacy_grace: LEGACY_STOP_GRACE,
    };
}

/// The argv and wait before the launcher's QMP fallback for one normal stop:
/// the bounded timeout form on engines advertising `stop --timeout`, the
/// legacy plain form on older engines. Pure, so argv tests pin both forms.
fn stop_plan(name: &str, timeout_supported: bool, limits: StopLimits) -> (Vec<String>, Duration) {
    if timeout_supported {
        (
            super::argv::stop_timeout_args(name, limits.timeout_secs),
            limits.timeout_wait,
        )
    } else {
        (super::argv::stop_args(name), limits.legacy_grace)
    }
}

fn exit_output(status: std::process::ExitStatus) -> Output {
    Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    }
}

/// One stop child reaped within a bound: `killed` marks a child killed at the
/// deadline rather than one that exited with its own status.
struct ReapedStopChild {
    output: Option<Output>,
    killed: bool,
}

fn reap_bounded(child: &mut Child, timeout: Duration) -> ReapedStopChild {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return ReapedStopChild {
                    output: Some(exit_output(status)),
                    killed: false,
                };
            }
            Ok(None) => {}
            Err(_) => break,
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = match child.try_wait() {
        Ok(Some(status)) => {
            return ReapedStopChild {
                output: Some(exit_output(status)),
                killed: false,
            };
        }
        _ => {
            let _ = child.kill();
            child.wait().ok()
        }
    };
    ReapedStopChild {
        output: status.map(exit_output),
        killed: true,
    }
}

fn stop_reply(output: Option<&Output>) -> String {
    match output {
        Some(output) => {
            let text = crate::output::combined(output);
            let text = text.trim();
            if text.is_empty() {
                String::from("VM stopped")
            } else {
                text.to_owned()
            }
        }
        None => String::from("VM stopped"),
    }
}

impl CtlClient {
    /// Stops a VM: bounded graceful `reims-ctl stop --timeout` on engines
    /// that advertise it (legacy plain stop otherwise), with QMP `quit` only
    /// after the longer bounded wait if QEMU is still alive.
    ///
    /// Exit 0 (guest shut down) and exit 3 (powered off unasked after the
    /// timeout) are completed stops; any other non-zero exit is an error.
    ///
    /// # Errors
    ///
    /// Returns the tool's failure text when it refuses to stop the VM, or
    /// when the VM is still alive after both paths.
    pub(crate) fn stop(&self, name: &str) -> AppResult<String> {
        self.stop_with_limits(name, StopLimits::DEFAULT)
    }

    /// [`Self::stop`] under explicit budgets (tests prove the timeout,
    /// legacy-fallback and QMP-fallback paths without production waits).
    fn stop_with_limits(&self, name: &str, limits: StopLimits) -> AppResult<String> {
        let timeout_supported = self.stop_timeout_supported();
        let (args, grace) = stop_plan(name, timeout_supported, limits);
        let Some(pid) = self.qemu_pid(name) else {
            // No pidfile to poll: keep the tool's own bounded wait.
            let output = self
                .output_bounded(args.iter(), super::CTL_ACTION_TIMEOUT)
                .map_err(|error| AppError::Ctl(format!("cannot stop VM: {error}")))?;
            return match StopStatus::classify(&output.status) {
                StopStatus::Failed => Err(AppError::Ctl(detail(&output))),
                StopStatus::ShutDown | StopStatus::PoweredOffUnasked => {
                    crate::vm::close_network_session(name);
                    self.clear_stream_runtime(name);
                    Ok(stdout(&output))
                }
            };
        };
        let mut child = self
            .command()
            .args(&args)
            .spawn()
            .map_err(|error| AppError::Ctl(format!("cannot stop VM: {error}")))?;
        let deadline = Instant::now() + grace;
        let mut status = None;
        loop {
            if status.is_none()
                && let Ok(Some(waited)) = child.try_wait()
            {
                status = Some(waited);
            }
            if !reims_platform::qemu_process_is_alive(pid) {
                break;
            }
            if status
                .as_ref()
                .is_some_and(|status| StopStatus::classify(status).is_failure())
            {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let mut reaped = status.map(|status| ReapedStopChild {
            output: Some(exit_output(status)),
            killed: false,
        });
        let mut quit = None;
        if reims_platform::qemu_process_is_alive(pid) {
            if reaped.is_none() {
                // The tool overran its own bounded stop: end it before the
                // fallback talks to QEMU so the two never race or issue
                // duplicate stop commands.
                reaped = Some(reap_bounded(&mut child, Duration::ZERO));
            }
            let child_failed = reaped.as_ref().is_some_and(|reaped| {
                !reaped.killed
                    && reaped
                        .output
                        .as_ref()
                        .is_some_and(|output| StopStatus::classify(&output.status).is_failure())
            });
            if !child_failed && reims_platform::qemu_process_is_alive(pid) {
                quit = Some(self.qmp_quit(name));
                let _ = wait_qemu_dead(pid, STOP_QEMU_DEAD_WAIT);
            }
        }
        if reaped.is_none() {
            // QEMU stopped before the tool exited: reap it with a bound so a
            // lingering process cannot outlive the VM it was stopping.
            reaped = Some(reap_bounded(&mut child, STOP_REAP_TIMEOUT));
        }
        let reaped = reaped.unwrap_or(ReapedStopChild {
            output: None,
            killed: true,
        });
        let natural_failure = if reaped.killed {
            None
        } else {
            reaped
                .output
                .as_ref()
                .map(|output| output.status)
                .filter(|status| StopStatus::classify(status).is_failure())
        };
        if let Some(status) = natural_failure {
            return Err(AppError::Ctl(format!(
                "reims-ctl stop failed with {status}"
            )));
        }
        if reims_platform::qemu_process_is_alive(pid) {
            let quit = quit.map_or("the QMP quit fallback was not reached", QmpQuit::describe);
            return Err(AppError::Ctl(format!(
                "VM did not stop after graceful shutdown and QMP quit ({quit})"
            )));
        }
        // QEMU is gone: its packetbridge listeners and Stream runtime files
        // must not outlive it.
        crate::vm::close_network_session(name);
        self.clear_stream_runtime(name);
        Ok(stop_reply(reaped.output.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::{StopLimits, StopStatus, stop_plan};
    use crate::actions::ctl::argv;
    use std::time::Duration;

    #[test]
    fn stop_argv_uses_positive_timeout_and_keeps_legacy_and_force_forms() {
        let timeout = argv::stop_timeout_args("vm1", 8);
        assert_eq!(
            timeout,
            vec![
                String::from("stop"),
                String::from("vm1"),
                String::from("--timeout"),
                String::from("8"),
            ]
        );
        assert!(
            timeout[3].parse::<u64>().is_ok_and(|seconds| seconds > 0),
            "{timeout:?}"
        );
        assert_eq!(
            argv::stop_args("vm1"),
            vec![String::from("stop"), String::from("vm1")]
        );
        assert_eq!(
            argv::stop_force_args("vm1"),
            vec![
                String::from("stop"),
                String::from("vm1"),
                String::from("--force"),
            ]
        );
        assert_eq!(argv::stop_help_args(), ["stop", "--help"]);
        assert_eq!(
            argv::stop_timeout_args("vm1", 1)[3],
            String::from("1"),
            "a positive timeout is passed verbatim"
        );
    }

    #[test]
    fn stop_plan_passes_positive_timeout_and_waits_longer_before_fallback() {
        let limits = StopLimits::DEFAULT;
        assert!(limits.timeout_secs > 0);
        assert!(
            limits.timeout_wait > Duration::from_secs(limits.timeout_secs),
            "the QMP fallback must wait past the tool's own timeout: {:?}",
            limits.timeout_wait
        );
        let (args, wait) = stop_plan("vm1", true, limits);
        assert_eq!(args[3], limits.timeout_secs.to_string());
        assert_eq!(wait, limits.timeout_wait);
        let (legacy_args, legacy_wait) = stop_plan("vm1", false, limits);
        assert_eq!(legacy_args, vec![String::from("stop"), String::from("vm1")]);
        assert_eq!(legacy_wait, limits.legacy_grace);
    }

    #[test]
    fn stop_status_classifies_exit_codes() {
        assert_eq!(StopStatus::from_code(Some(0)), StopStatus::ShutDown);
        assert_eq!(
            StopStatus::from_code(Some(3)),
            StopStatus::PoweredOffUnasked
        );
        for code in [Some(1), Some(2), Some(4), None] {
            assert_eq!(StopStatus::from_code(code), StopStatus::Failed, "{code:?}");
        }
    }

    #[cfg(unix)]
    mod scripted {
        use super::super::StopLimits;
        use crate::CtlClient;
        use crate::actions::ctl::ctl_vm_dir;
        use reims_engine_mgr::{Tool, tool};
        use std::path::Path;
        use std::process::{Child, Command};
        use std::time::Duration;

        fn write_ctl(root: &Path, help: &str, stop_body: &str) -> std::path::PathBuf {
            let bin = tool(root, "test-engine", Tool::ReimsCtl);
            let bin_dir = bin.parent().expect("bin dir");
            std::fs::create_dir_all(bin_dir).expect("bin dir");
            let body = format!(
                "#!/bin/sh\ncase \"$1 $2\" in\n  \"stop --help\")\n    printf '%s\\n' \"{help}\"\n    exit 0\n    ;;\nesac\ncase \"$1\" in\n  stop)\n{stop_body}\n    ;;\nesac\nexit 0\n"
            );
            reims_testkit::write_executable(bin_dir, "reims-ctl", "", &body);
            bin
        }

        fn spawn_fake_qemu(root: &Path) -> Child {
            let dir = root.join("fake-qemu");
            std::fs::create_dir_all(&dir).expect("qemu dir");
            let sleep = reims_platform::find_executable(&["sleep"]).expect("sleep on PATH");
            let bin = dir.join("qemu-system-x86_64");
            std::fs::copy(&sleep, &bin).expect("copy sleep as qemu");
            Command::new(&bin)
                .arg("30")
                .spawn()
                .expect("spawn fake qemu")
        }

        fn seed_qemu(root: &Path, name: &str) -> u32 {
            let ctl_dir = ctl_vm_dir(root, name);
            std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
            let mut qemu = spawn_fake_qemu(root);
            let pid = qemu.id();
            std::fs::write(ctl_dir.join("qemu.pid"), pid.to_string()).expect("qemu.pid");
            std::thread::spawn(move || {
                let _ = qemu.wait();
            });
            pid
        }

        fn kill_body(calls: &Path, pidfile: &Path, exit: &str) -> String {
            format!(
                "    printf '%s\\n' \"$*\" >> '{}'\n    kill \"$(cat '{}')\" 2>/dev/null\n    exit {exit}",
                calls.display(),
                pidfile.display()
            )
        }

        #[test]
        fn normal_stop_passes_a_positive_timeout_to_reims_ctl() {
            let root = reims_testkit::temp_root();
            let name = "vm1";
            let pid = seed_qemu(root.path(), name);
            let calls = root.path().join("calls.log");
            let pidfile = ctl_vm_dir(root.path(), name).join("qemu.pid");
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS> [--force]",
                &kill_body(&calls, &pidfile, "0"),
            );
            let client = CtlClient::at(root.path(), "test-engine");
            client.stop(name).expect("stop succeeds");
            let logged = std::fs::read_to_string(&calls).expect("calls log");
            let parts: Vec<&str> = logged.split_whitespace().collect();
            assert_eq!(&parts[..2], ["stop", name], "{logged}");
            let at = parts
                .iter()
                .position(|part| *part == "--timeout")
                .unwrap_or_else(|| panic!("--timeout not passed: {logged}"));
            let seconds: u64 = parts[at + 1].parse().expect("positive timeout seconds");
            assert!(seconds > 0, "timeout must be positive: {logged}");
            assert!(!logged.contains("--force"), "{logged}");
            assert!(!reims_platform::qemu_process_is_alive(pid));
        }

        #[test]
        fn legacy_engine_without_timeout_keeps_the_plain_stop_argv() {
            let root = reims_testkit::temp_root();
            let name = "vm1";
            let pid = seed_qemu(root.path(), name);
            let calls = root.path().join("calls.log");
            let pidfile = ctl_vm_dir(root.path(), name).join("qemu.pid");
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> [--force]",
                &kill_body(&calls, &pidfile, "0"),
            );
            let client = CtlClient::at(root.path(), "test-engine");
            client.stop(name).expect("legacy stop succeeds");
            let logged = std::fs::read_to_string(&calls).expect("calls log");
            assert_eq!(logged.trim(), format!("stop {name}"), "{logged}");
            assert!(!logged.contains("--timeout"), "{logged}");
            assert!(!reims_platform::qemu_process_is_alive(pid));
        }

        #[test]
        fn force_stop_argv_stays_plain_force_without_timeout() {
            let root = reims_testkit::temp_root();
            let name = "vm1";
            let pid = seed_qemu(root.path(), name);
            let calls = root.path().join("calls.log");
            let pidfile = ctl_vm_dir(root.path(), name).join("qemu.pid");
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> [--force]",
                &kill_body(&calls, &pidfile, "0"),
            );
            let client = CtlClient::at(root.path(), "test-engine");
            client.stop_force(name).expect("force stop succeeds");
            let logged = std::fs::read_to_string(&calls).expect("calls log");
            assert_eq!(logged.trim(), format!("stop {name} --force"), "{logged}");
            assert!(!logged.contains("--timeout"), "{logged}");
            assert!(!reims_platform::qemu_process_is_alive(pid));
        }

        #[test]
        fn graceful_stop_completes_in_one_call_and_reports_stopped() {
            let root = reims_testkit::temp_root();
            let name = "vm1";
            let pid = seed_qemu(root.path(), name);
            let calls = root.path().join("calls.log");
            let pidfile = ctl_vm_dir(root.path(), name).join("qemu.pid");
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS> [--force]",
                &kill_body(&calls, &pidfile, "0"),
            );
            let client = CtlClient::at(root.path(), "test-engine");
            let reply = client.stop(name).expect("graceful stop succeeds");
            assert_eq!(reply, "VM stopped");
            let logged = std::fs::read_to_string(&calls).expect("calls log");
            assert_eq!(
                logged
                    .lines()
                    .filter(|line| line.starts_with("stop "))
                    .count(),
                1,
                "the stop tool ran once: {logged}"
            );
            assert!(!reims_platform::qemu_process_is_alive(pid));
        }

        #[test]
        fn stop_powered_off_unasked_exit_three_is_a_completed_stop() {
            let root = reims_testkit::temp_root();
            let name = "vm1";
            let pid = seed_qemu(root.path(), name);
            let calls = root.path().join("calls.log");
            let pidfile = ctl_vm_dir(root.path(), name).join("qemu.pid");
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS> [--force]",
                &kill_body(&calls, &pidfile, "3"),
            );
            let client = CtlClient::at(root.path(), "test-engine");
            assert_eq!(
                client.stop(name).expect("exit 3 is a completed stop"),
                "VM stopped"
            );
            assert!(!reims_platform::qemu_process_is_alive(pid));
        }

        #[test]
        fn other_nonzero_stop_status_is_an_error() {
            let root = reims_testkit::temp_root();
            let name = "vm1";
            let pid = seed_qemu(root.path(), name);
            let calls = root.path().join("calls.log");
            let pidfile = ctl_vm_dir(root.path(), name).join("qemu.pid");
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS> [--force]",
                &kill_body(&calls, &pidfile, "1"),
            );
            let client = CtlClient::at(root.path(), "test-engine");
            let error = client.stop(name).expect_err("exit 1 is a failed stop");
            assert!(
                error.to_string().contains("reims-ctl stop failed"),
                "{error}"
            );
            assert!(!reims_platform::qemu_process_is_alive(pid));
        }

        #[test]
        fn stop_without_pidfile_accepts_exit_three_and_rejects_failures() {
            let root = reims_testkit::temp_root();
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS>",
                "    printf '%s\\n' powered-off\n    exit 3",
            );
            let client = CtlClient::at(root.path(), "test-engine");
            assert_eq!(
                client.stop("vm1").expect("exit 3 is a completed stop"),
                "powered-off"
            );

            let failed = reims_testkit::temp_root();
            write_ctl(
                failed.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS>",
                "    printf '%s\\n' refused >&2\n    exit 1",
            );
            let client = CtlClient::at(failed.path(), "test-engine");
            let error = client.stop("vm1").expect_err("exit 1 is a failed stop");
            assert!(error.to_string().contains("refused"), "{error}");
        }

        #[test]
        fn stop_timeout_probe_follows_stop_help_not_the_manifest_namespace() {
            let root = reims_testkit::temp_root();
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS>",
                "    exit 0",
            );
            let engine_dir = root.path().join("engines").join("test-engine");
            std::fs::create_dir_all(&engine_dir).expect("engine dir");
            std::fs::write(
                engine_dir.join("manifest.json"),
                r#"{"capabilities":["reims-ctl-create-graphics"]}"#,
            )
            .expect("manifest");
            let client = CtlClient::at(root.path(), "test-engine");
            assert!(
                client.stop_timeout_supported(),
                "stop --help decides --timeout support"
            );
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> [--force]",
                "    exit 0",
            );
            let client = CtlClient::at(root.path(), "test-engine");
            assert!(!client.stop_timeout_supported());
        }

        #[test]
        fn hung_stop_falls_back_to_one_qmp_quit_without_duplicating_stop() {
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::{Arc, Mutex};

            let _session_lock = crate::qmp::lock_for_test();
            let root = reims_testkit::temp_root();
            let name = "vm1";
            let ctl_dir = ctl_vm_dir(root.path(), name);
            std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
            let calls = root.path().join("calls.log");
            write_ctl(
                root.path(),
                "usage: reims-ctl stop <NAME> --timeout <SECONDS> [--force]",
                &format!(
                    "    printf '%s\\n' \"$*\" >> '{}'\n    exec sleep 30",
                    calls.display()
                ),
            );
            let qemu = Arc::new(Mutex::new(spawn_fake_qemu(root.path())));
            let pid = qemu.lock().expect("qemu").id();
            std::fs::write(ctl_dir.join("qemu.pid"), pid.to_string()).expect("qemu.pid");
            let socket = crate::actions::ctl::qmp_socket_path(root.path(), name);
            let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let qemu_handler = Arc::clone(&qemu);
            let server = std::thread::spawn(move || {
                crate::qmp::serve_fake_qmp_listener(
                    listener,
                    &stop_thread,
                    move |request, _captured| {
                        if request.get("execute").and_then(serde_json::Value::as_str)
                            == Some("quit")
                        {
                            let mut child = qemu_handler.lock().expect("fake qemu");
                            let _ = child.kill();
                            let _ = child.wait();
                            return crate::qmp::FakeAction::DropWithoutReply;
                        }
                        crate::qmp::FakeAction::AutoReply
                    },
                )
            });
            let client = CtlClient::at(root.path(), "test-engine");
            let limits = StopLimits {
                timeout_secs: 1,
                timeout_wait: Duration::from_millis(300),
                legacy_grace: Duration::from_millis(300),
            };
            let reply = client
                .stop_with_limits(name, limits)
                .expect("QMP quit fallback stops the VM");
            assert_eq!(reply, "VM stopped");
            stop.store(true, Ordering::SeqCst);
            crate::qmp::wake_fake_qmp_listener(&socket).expect("wake listener");
            let (captured, _connections) = server.join().expect("fake qmp server");
            let quits = captured
                .iter()
                .filter(|request| {
                    request.get("execute").and_then(serde_json::Value::as_str) == Some("quit")
                })
                .count();
            assert_eq!(quits, 1, "exactly one QMP quit: {captured:?}");
            let logged = std::fs::read_to_string(&calls).expect("calls log");
            let stop_calls = logged
                .lines()
                .filter(|line| line.starts_with("stop "))
                .count();
            assert_eq!(stop_calls, 1, "no duplicate stop spawned: {logged}");
            assert!(!reims_platform::qemu_process_is_alive(pid));
        }
    }
}
