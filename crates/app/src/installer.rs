//! Engine catalog handling and macOS installer preparation.

use crate::ActionKind;
use crate::CatalogState;
use crate::InstallerKind;
use crate::InstallerState;
use crate::Message;
use crate::Studio;
use crate::catalog;
use crate::error::AppError;
use crate::host_setup;
use crate::output;
use crate::selected;
use crate::state::Job;
use crate::ui::theme::{Notice, NoticeArg, Tone};
use iced::Task;
use reims_core::prelude::EngineRelease;
use reims_engine_mgr::Tool;
use reims_engine_mgr::tool;
use std::io::BufRead;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;

/// Budget for one bundled-tool invocation on the install path (the
/// `qemu-img` DMG conversion here, firmware and disk work in
/// `vm::create`): a healthy conversion or disk create takes seconds to
/// minutes even on a slow disk, so ten minutes only fires on a wedged
/// child. On expiry the bounded runner kills and reaps it and the caller
/// reports the tool and the deadline instead of blocking a worker
/// forever.
pub(crate) const BUNDLED_TOOL_TIMEOUT: Duration = Duration::from_secs(600);

/// Deadline for one `reims-util online/offline-installer` run: a healthy
/// install downloads ~1 GB (online) or 13-20 GB (offline) plus conversion,
/// so half an hour only fires on a wedged tool. On expiry the child is
/// killed and reaped and the caller reports the deadline instead of
/// blocking a worker forever.
const INSTALLER_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Poll slice of the bounded progress loop: the deadline is re-checked at
/// this cadence even while `reims-util` writes nothing.
const INSTALLER_POLL: Duration = Duration::from_millis(250);

/// How often the post-EOF wait polls the child before the deadline kills it.
const INSTALLER_WAIT_POLL: Duration = Duration::from_millis(20);

/// Bound for one JSON event line: a real `reims-util --json` event is a few
/// hundred bytes, so 64 KiB only fires on a tool (or a descendant) writing a
/// malformed separator-free run, which must not grow the reader's buffer.
const MAX_EVENT_LINE_BYTES: usize = 64 * 1024;

/// Kills and reaps `child`; the wait is mandatory so a killed installer can
/// never linger as a zombie or keep writing into the image folder.
fn kill_and_reap(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

// The `String` payload is the retained boundary for direct callers that
// still speak the legacy text form; the `CatalogFetched` message handler
// converts its typed `AppError` to this text before calling here.
pub(crate) fn apply_catalog(studio: &mut Studio, result: Result<Vec<EngineRelease>, String>) {
    match result {
        Ok(engines) => {
            studio.selected_engine =
                catalog::preferred_engine_index(&engines, &studio.portable_root, studio.channel);
            studio.catalog_state = CatalogState::Remote;
            let count = u64::try_from(engines.len()).unwrap_or(u64::MAX);
            studio.status = Notice::key_args(
                Tone::Success,
                "act-catalog-loaded",
                [("count", NoticeArg::number(count))],
            );
            studio
                .logs
                .push(studio.locale.tr_count("act-catalog-log", count));
            studio.engines = engines;
        }
        Err(error) => {
            let fallback = catalog::load_channel(&studio.portable_root, studio.channel);
            match fallback {
                Ok(list) => {
                    studio.engines = list;
                    studio.selected_engine = catalog::preferred_engine_index(
                        &studio.engines,
                        &studio.portable_root,
                        studio.channel,
                    );
                    studio.catalog_state = CatalogState::Cached;
                    studio.status = Notice::key_error("act-offline-cached", &error);
                }
                Err(_) => {
                    studio.status = Notice::key_error("act-catalog-unavailable", &error);
                }
            }
            studio.push_log(studio.locale.tr_error("act-catalog-refresh-failed", error));
        }
    }
}

pub(crate) fn start_install(studio: &mut Studio) -> Task<Message> {
    let Some(engine) = selected(studio).cloned() else {
        studio.status = Notice::key(Tone::Error, "act-select-engine-install");
        return Task::none();
    };
    start_install_engine(studio, engine)
}

/// Starts download, verification and unpack of one explicit engine build,
/// regardless of the catalog selection (the engine update banner's flow).
pub(crate) fn start_install_engine(studio: &mut Studio, engine: EngineRelease) -> Task<Message> {
    let counter = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    studio.engine_install.counter = counter.clone();
    studio.engine_install.cancel = cancel.clone();
    studio.engine_install.downloaded = 0;
    studio.engine_install.total = engine.archive_size;
    studio.engine_install.installing = true;
    studio.engine_install.failed = false;
    studio.pending_action = Some(Job::start(ActionKind::Install));
    studio.status = Notice::key_args(
        Tone::Info,
        "act-downloading-engine",
        [("id", NoticeArg::text(&engine.engine_id))],
    );
    studio.toasts.busy(
        studio.locale.tr("act-installing-engine"),
        Some(studio.locale.tr_args(
            "act-downloading",
            &crate::i18n::make_args([("id", crate::i18n::str_arg(&engine.engine_id))]),
        )),
    );
    let root = studio.portable_root.clone();
    let engine_id = engine.engine_id.clone();
    Task::perform(
        async move {
            let result = match tokio::task::spawn_blocking(move || {
                catalog::install_with_cancel(&root, &engine, counter, cancel)
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(format!("install task failed: {error}"))),
            };
            (engine_id, result)
        },
        |(engine_id, result)| Message::EngineInstalled { engine_id, result },
    )
}

/// Opens a URL in the host's default browser.
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    open_target(url, true)
}

/// Opens a folder in the host's file manager.
pub(crate) fn open_path(path: &str) -> Result<(), String> {
    open_target(path, false)
}

/// The one opener dispatch behind [`open_url`]/[`open_path`]: `url` only
/// widens the Linux candidate list (a browser cannot open a folder);
/// Windows (`explorer.exe`) and macOS (`open`) take either target.
fn open_target(target: &str, url: bool) -> Result<(), String> {
    #[cfg(not(target_os = "linux"))]
    let _ = url;
    #[cfg(windows)]
    let result = Command::new("explorer.exe").arg(target).spawn();
    #[cfg(target_os = "linux")]
    let result = open_on_linux(target, url);
    #[cfg(not(any(windows, target_os = "linux")))]
    let result = Command::new("open").arg(target).spawn();
    result.map(|_| ()).map_err(|error| error.to_string())
}

/// Linux opener candidates in preference order, with the leading arguments
/// each needs (`gio` takes its `open` subcommand). URLs may fall back to a
/// browser; folders only to a file-manager-capable opener.
#[cfg(any(target_os = "linux", test))]
fn linux_open_candidates(url: bool) -> &'static [(&'static str, &'static [&'static str])] {
    const URL_OPENERS: &[(&str, &[&str])] = &[
        ("xdg-open", &[]),
        ("gio", &["open"]),
        ("sensible-browser", &[]),
    ];
    const PATH_OPENERS: &[(&str, &[&str])] = &[("xdg-open", &[]), ("gio", &["open"])];
    if url { URL_OPENERS } else { PATH_OPENERS }
}

/// Opens `target` on Linux with the first candidate present on `PATH`.
#[cfg(target_os = "linux")]
fn open_on_linux(target: &str, url: bool) -> std::io::Result<()> {
    let candidates = linux_open_candidates(url);
    for (program, leading) in candidates {
        if reims_platform::find_executable(&[program]).is_none() {
            continue;
        }
        return Command::new(program)
            .args(*leading)
            .arg(target)
            .spawn()
            .map(|_| ());
    }
    let tried: Vec<&str> = candidates.iter().map(|(program, _)| *program).collect();
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("no opener found on PATH (tried {})", tried.join(", ")),
    ))
}

/// Maps the wizard's macOS version to a `reims-util online-installer` version.
pub(crate) fn installer_version(version: &str) -> String {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        return String::from("latest");
    }
    // Apple build ids are case-sensitive (`25G83`, never `25g83`) and have
    // no marketing slug: hand the canonical spelling through untouched.
    if let Ok(crate::macos_version::MacOsVersion::Build(build)) =
        crate::macos_version::MacOsVersion::parse(trimmed)
    {
        return build;
    }
    // Every named family maps to its listed slug (`26.4` -> tahoe, `15.2` ->
    // sequoia, `10.15.7` -> catalina); an unnamed release stays numeric so
    // validation can refuse it instead of inventing a family.
    if let Some(name) = crate::macos_version::marketing_name(trimmed) {
        return name.to_owned();
    }
    crate::macos_version::MacOsVersion::parse(trimmed).map_or_else(
        |_| trimmed.to_ascii_lowercase(),
        |parsed| parsed.to_string(),
    )
}

/// Starts the automatic installer download on a background task so the GUI
/// stays responsive while Apple's recovery image is fetched and converted.
pub(crate) fn prepare_installer_task(studio: &mut Studio) -> Task<Message> {
    studio.status = Notice::key_args(
        Tone::Info,
        "act-downloading-installer",
        [("version", NoticeArg::text(&studio.form.macos_version))],
    );
    studio.installer.state =
        InstallerState::Downloading(studio.status.resolve(&studio.locale.translator));
    studio.toasts.busy(
        studio.locale.tr("act-preparing-installer"),
        Some(studio.locale.tr("act-starting-download")),
    );
    studio.installer.done = Arc::new(AtomicU64::new(0));
    studio.installer.total = Arc::new(AtomicU64::new(0));
    studio.installer.progress = 0;
    studio.installer.progress_total = 0;
    let done_counter = studio.installer.done.clone();
    let total_counter = studio.installer.total.clone();
    let root = studio.portable_root.clone();
    let vm_name = studio.vm.name.clone();
    let engine_id = studio.engine_id().map(str::to_owned);
    let (util, img) = match engine_id {
        Some(id) => (
            Some(tool(&root, &id, Tool::ReimsUtil)),
            Some(tool(&root, &id, Tool::QemuImg)),
        ),
        None => (None, None),
    };
    let version = installer_version(&studio.form.macos_version);
    let full_version = studio.form.macos_version.clone();
    let kind = studio.installer.kind;
    let custom = studio.installer.source.clone();
    let config = crate::read_vm_config(&root, &vm_name)
        .ok()
        .or_else(|| crate::vm::vm_config(studio).ok());
    let installers = config.as_ref().map_or_else(
        || root.join("installers"),
        |config| crate::vm_paths::installers_dir(&root, &vm_name, config),
    );
    let installer_dir = config.as_ref().map_or_else(
        || reims_engine_mgr::vm_dir(&root, &vm_name),
        |config| crate::vm_paths::storage_dir(&root, &vm_name, config),
    );
    let locale = studio.locale.active;
    Task::perform(
        async move {
            let outcome = tokio::task::spawn_blocking(move || {
                let tr = crate::i18n::Translator::new(locale);
                let (Some(util), Some(img)) = (util, img) else {
                    return Err(tr.format("inst-no-engine"));
                };
                prepare_installer_sync(InstallerJob {
                    util: &util,
                    img: &img,
                    kind,
                    version: &version,
                    full_version: &full_version,
                    custom: &custom,
                    portable_root: &root,
                    installers: &installers,
                    installer_dir: &installer_dir,
                    done: &done_counter,
                    total: &total_counter,
                    tr: &tr,
                })
            })
            .await;
            match outcome {
                Ok(result) => result,
                Err(error) => Err(format!("installer task failed: {error}")),
            }
        },
        Message::InstallerPrepared,
    )
}

/// Downloads Apple's recovery image with the bundled `reims-util`, then makes
/// the raw `installer.img` QEMU attaches. Mirrors `reims-ctl`'s `create` flow.
pub(crate) struct InstallerJob<'a> {
    pub(crate) util: &'a Path,
    pub(crate) img: &'a Path,
    pub(crate) kind: InstallerKind,
    pub(crate) version: &'a str,
    pub(crate) full_version: &'a str,
    pub(crate) custom: &'a str,
    /// Portable root for the bundled tool's HOME/cache environment.
    pub(crate) portable_root: &'a Path,
    pub(crate) installers: &'a Path,
    /// Folder holding `installer.img`: the VM's storage folder (default or
    /// custom), not necessarily its contract folder.
    pub(crate) installer_dir: &'a Path,
    pub(crate) done: &'a AtomicU64,
    pub(crate) total: &'a AtomicU64,
    /// Translator for the job's authored error sentences (built from the
    /// locale captured when the task started).
    pub(crate) tr: &'a crate::i18n::Translator,
}

/// Forwards `reader`'s output to `lines_tx` as capped, lossily decoded text
/// lines: a separator-free run is split into bounded chunks instead of
/// growing one buffer without bound, and a cap that cuts a multibyte code
/// point decodes to a replacement character (the malformed-JSON skip the
/// caller already does) instead of failing the whole install with
/// `InvalidData`.
fn forward_event_lines(reader: impl std::io::Read, lines_tx: mpsc::Sender<Result<String, String>>) {
    let mut reader = std::io::BufReader::new(reader);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader
            .by_ref()
            .take(MAX_EVENT_LINE_BYTES as u64)
            .read_until(b'\n', &mut bytes)
        {
            Ok(0) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&bytes).into_owned();
                if lines_tx.send(Ok(line)).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = lines_tx.send(Err(error.to_string()));
                break;
            }
        }
    }
}

/// Runs `reims-util --json` to completion, forwarding progress and returning
/// the image path from its final `done` event.
pub(crate) fn run_with_progress(
    command: &mut Command,
    done: &AtomicU64,
    total: &AtomicU64,
    tr: &crate::i18n::Translator,
) -> Result<PathBuf, String> {
    run_with_progress_bounded(command, done, total, INSTALLER_TIMEOUT, tr)
}

/// [`run_with_progress`] under an explicit deadline (a parameter so tests
/// can prove the deadline path without waiting the production budget).
///
/// stdout is read on a helper thread and polled against one deadline, so a
/// tool that hangs without writing is killed and reaped instead of blocking
/// the caller on a read that never returns; a stdout read error, a timeout
/// and a post-EOF child that never exits all take the same kill-then-wait
/// path before the error is returned.
fn run_with_progress_bounded(
    command: &mut Command,
    done: &AtomicU64,
    total: &AtomicU64,
    timeout: Duration,
    tr: &crate::i18n::Translator,
) -> Result<PathBuf, String> {
    let err = |key: &str, value: String| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([(
                "error",
                crate::i18n::owned_arg(value),
            )])),
        )
    };
    let deadline = Instant::now() + timeout;
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| err("inst-cannot-run-util", error.to_string()))?;
    let Some(stdout) = child.stdout.take() else {
        kill_and_reap(&mut child);
        return Err(tr.format("inst-cannot-read-progress"));
    };
    // The reader owns the pipe: lines travel to the polling loop below, and
    // a read error is delivered as the last message instead of unwinding
    // past a still-running child. The thread is deliberately detached - it
    // can only be joined after EOF, and a descendant may hold the pipe open
    // past the deadline - so it exits on EOF, on a read error, or when the
    // receiver is dropped (the send fails); killing and reaping the child
    // closes the tool's end, and the thread holds nothing but the pipe.
    let (lines_tx, lines_rx) = mpsc::channel();
    std::thread::spawn(move || forward_event_lines(stdout, lines_tx));
    let mut image = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            kill_and_reap(&mut child);
            return Err(err(
                "inst-cannot-wait",
                format!("reims-util did not finish within {timeout:?}"),
            ));
        }
        match lines_rx.recv_timeout(remaining.min(INSTALLER_POLL)) {
            Ok(Ok(line)) => {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                match value.get("event").and_then(serde_json::Value::as_str) {
                    Some("progress") => {
                        if let Some(value) = value.get("done").and_then(serde_json::Value::as_u64) {
                            done.store(value, Ordering::Relaxed);
                        }
                        if let Some(value) = value.get("total").and_then(serde_json::Value::as_u64)
                        {
                            total.store(value, Ordering::Relaxed);
                        }
                    }
                    Some("done") => {
                        image = value
                            .get("result")
                            .and_then(|result| result.get("image"))
                            .and_then(serde_json::Value::as_str)
                            .map(PathBuf::from);
                    }
                    Some("error") => {
                        // The tool reported failure and may keep its stdout
                        // open (or sit on it) before exiting: waiting for EOF
                        // or the deadline would only delay the answer. Kill
                        // and reap now, then report the tool's own message.
                        let message = value
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .map_or_else(
                                || String::from("reims-util reported an error"),
                                str::to_owned,
                            );
                        kill_and_reap(&mut child);
                        return Err(message);
                    }
                    _ => {}
                }
            }
            Ok(Err(error)) => {
                kill_and_reap(&mut child);
                return Err(err("inst-cannot-read-output", error));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // stdout reached EOF, but the tool may still be running: wait for it
    // under the same deadline, killing it on expiry.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_and_reap(&mut child);
                    return Err(err(
                        "inst-cannot-wait",
                        format!("reims-util did not finish within {timeout:?}"),
                    ));
                }
                std::thread::sleep(INSTALLER_WAIT_POLL);
            }
            Err(error) => {
                kill_and_reap(&mut child);
                return Err(err("inst-cannot-wait", error.to_string()));
            }
        }
    };
    if !status.success() {
        return Err(tr.format_args(
            "inst-exited",
            Some(&crate::i18n::make_args([(
                "status",
                crate::i18n::owned_arg(status.to_string()),
            )])),
        ));
    }
    image.ok_or_else(|| tr.format("inst-no-image"))
}

pub(crate) fn prepare_installer_sync(job: InstallerJob<'_>) -> Result<(), String> {
    let InstallerJob {
        util,
        img,
        kind,
        version,
        full_version,
        custom,
        portable_root,
        installers,
        installer_dir,
        done,
        total,
        tr,
    } = job;
    let not_found = |path: &Path| {
        tr.format_args(
            "inst-image-not-found",
            Some(&crate::i18n::make_args([(
                "path",
                crate::i18n::owned_arg(path.display().to_string()),
            )])),
        )
    };
    let dst = installer_dir.join("installer.img");
    if dst.is_file() && std::fs::metadata(&dst).is_ok_and(|meta| meta.len() > 0) {
        return Ok(());
    }
    if !util.is_file() {
        return Err(tr.format("inst-no-binary"));
    }
    std::fs::create_dir_all(installer_dir).map_err(|error| error.to_string())?;
    let source = if kind == InstallerKind::Custom {
        let path = PathBuf::from(custom);
        if !path.is_file() {
            return Err(not_found(&path));
        }
        path
    } else {
        std::fs::create_dir_all(installers).map_err(|error| error.to_string())?;
        let subcommand = if kind == InstallerKind::Offline {
            "offline-installer"
        } else {
            "online-installer"
        };
        let requested = if kind == InstallerKind::Offline {
            full_version
        } else {
            version
        };
        let mut command = Command::new(util);
        host_setup::set_portable_env(&mut command, portable_root);
        command
            .arg("--json")
            .args([subcommand, requested])
            .arg("-o")
            .arg(installers);
        run_with_progress(&mut command, done, total, tr)?
    };
    if !source.is_file() {
        return Err(not_found(&source));
    }
    let part = installer_dir.join("installer.img.part");
    if is_udif_dmg(&source)? {
        let result =
            convert_dmg_to_raw(img, &source, &part, BUNDLED_TOOL_TIMEOUT).map_err(|error| {
                tr.format_args(
                    "inst-convert-cannot",
                    Some(&crate::i18n::make_args([(
                        "error",
                        crate::i18n::owned_arg(error.to_string()),
                    )])),
                )
            })?;
        if !result.status.success() {
            return Err(tr.format_args(
                "inst-convert-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(output::stderr(&result)),
                )])),
            ));
        }
    } else {
        std::fs::copy(&source, &part).map_err(|error| error.to_string())?;
    }
    std::fs::rename(&part, &dst).map_err(|error| error.to_string())
}

/// Runs the bundled `qemu-img` DMG-to-raw conversion, bounded by
/// `timeout`; `timeout` is a parameter so tests can prove the deadline
/// path without waiting the production budget.
fn convert_dmg_to_raw(
    img: &Path,
    source: &Path,
    part: &Path,
    timeout: Duration,
) -> Result<std::process::Output, reims_platform::BoundedToolError> {
    let mut convert = Command::new(img);
    convert
        .args(["convert", "-p", "-f", "dmg", "-O", "raw"])
        .arg(source)
        .arg(part);
    host_setup::no_console_window(&mut convert);
    reims_platform::run_bounded_output_command(&mut convert, timeout)
}

/// A UDIF DMG carries `koly` in its 512-byte trailer; a UDRW image is raw.
pub(crate) fn is_udif_dmg(path: &Path) -> Result<bool, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let length = file
        .seek(SeekFrom::End(0))
        .map_err(|error| error.to_string())?;
    if length < 512 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-512))
        .map_err(|error| error.to_string())?;
    let mut trailer = [0u8; 512];
    file.read_exact(&mut trailer)
        .map_err(|error| error.to_string())?;
    Ok(&trailer[..4] == b"koly")
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    /// The bundled-tool budget is a policy number: minutes, not seconds,
    /// so a slow but healthy conversion or disk create is never killed.
    #[test]
    fn bundled_tool_timeout_stays_generous() {
        assert_eq!(super::BUNDLED_TOOL_TIMEOUT, Duration::from_secs(600));
    }

    /// A hung bundled tool is killed at the deadline and surfaces as a
    /// named timeout, not a blocked worker or an empty output.
    #[test]
    fn convert_dmg_to_raw_reports_a_hung_qemu_img_as_a_timeout() {
        let dir = std::env::temp_dir().join(format!("reims-installer-hang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("stub dir");
        let shim = reims_testkit::write_executable(
            &dir,
            "qemu-img",
            "@echo off\r\nping -n 11 127.0.0.1 >nul\r\n",
            "#!/bin/sh\nsleep 10\n",
        );
        let started = Instant::now();
        let error = super::convert_dmg_to_raw(
            &shim,
            std::path::Path::new("installer.dmg"),
            std::path::Path::new("installer.img.part"),
            Duration::from_millis(200),
        )
        .expect_err("a hung qemu-img must hit the deadline");
        assert!(
            matches!(error, reims_platform::BoundedToolError::Timeout { .. }),
            "{error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline bounds the call, took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A hung `reims-util` is killed at the installer deadline and the call
    /// returns a named error instead of blocking the worker; the child is
    /// reaped before the error returns (a survivor would keep the pipe open
    /// and the pid alive).
    #[test]
    fn installer_prepare_times_out_on_a_hung_reims_util() {
        use std::sync::atomic::AtomicU64;

        let dir =
            std::env::temp_dir().join(format!("reims-installer-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("stub dir");
        let pid_file = dir.join("child.pid");
        let shim = reims_testkit::write_executable(
            &dir,
            "reims-util",
            "@echo off\r\n:loop\r\ngoto loop\r\n",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nwhile :; do :; done\n",
                pid_file.display()
            ),
        );
        let done = AtomicU64::new(0);
        let total = AtomicU64::new(0);
        let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let started = Instant::now();
        let mut command = std::process::Command::new(&shim);
        let error = super::run_with_progress_bounded(
            &mut command,
            &done,
            &total,
            Duration::from_secs(1),
            &english,
        )
        .expect_err("a hung reims-util must hit the deadline");
        assert!(error.contains("reims-util"), "{error}");
        assert!(error.contains("did not finish within"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline bounds the call, took {:?}",
            started.elapsed()
        );
        #[cfg(unix)]
        {
            let pid: u32 = std::fs::read_to_string(&pid_file)
                .expect("stub wrote its pid")
                .trim()
                .parse()
                .expect("pid");
            assert!(
                !std::path::Path::new(&format!("/proc/{pid}")).exists(),
                "the hung child must be reaped, pid {pid} survived"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// URLs fall back from xdg-open through gio to a browser; folders stop
    /// at gio (a browser cannot open a directory).
    #[test]
    fn linux_opener_candidates_are_url_and_folder_specific() {
        let names = |url: bool| -> Vec<&'static str> {
            super::linux_open_candidates(url)
                .iter()
                .map(|(program, _)| *program)
                .collect()
        };
        assert_eq!(names(true), ["xdg-open", "gio", "sensible-browser"]);
        assert_eq!(names(false), ["xdg-open", "gio"]);
        // `gio` needs its `open` subcommand; the others take the target.
        for (program, leading) in super::linux_open_candidates(true) {
            if *program == "gio" {
                assert_eq!(*leading, ["open"]);
            } else {
                assert!(leading.is_empty(), "{program}");
            }
        }
    }

    /// An `error` event ends the run at once: the tool may keep stdout open
    /// after reporting it, so waiting for EOF would block until it exits (or
    /// the deadline fires) before the known failure is returned.
    #[test]
    fn installer_prepare_stops_at_an_error_event_instead_of_waiting_for_eof() {
        use std::sync::atomic::AtomicU64;

        let dir =
            std::env::temp_dir().join(format!("reims-installer-error-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("stub dir");
        let shim = reims_testkit::write_executable(
            &dir,
            "reims-util",
            "@echo off\r\necho {\"event\":\"error\",\"message\":\"boom\"}\r\nping -n 6 127.0.0.1 >nul\r\n",
            "#!/bin/sh\necho '{\"event\":\"error\",\"message\":\"boom\"}'\nsleep 5\n",
        );
        let done = AtomicU64::new(0);
        let total = AtomicU64::new(0);
        let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let started = Instant::now();
        let mut command = std::process::Command::new(&shim);
        let error = super::run_with_progress_bounded(
            &mut command,
            &done,
            &total,
            Duration::from_secs(10),
            &english,
        )
        .expect_err("the error event must fail the run");
        assert_eq!(error, "boom");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the error event must not wait for EOF, took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A line longer than the cap is split, lossily decoded, and skipped as
    /// malformed JSON - a cap that cuts a multibyte code point must not error
    /// the reader out and fail the whole install.
    #[test]
    fn a_capped_multibyte_event_line_is_skipped_without_a_read_error() {
        let valid = "{\"event\":\"progress\",\"done\":1}\n";
        let mut bytes = valid.as_bytes().to_vec();
        // One byte short of the cap of ASCII, then a 3-byte code point: the
        // cap cuts it after its first byte.
        bytes.extend(std::iter::repeat_n(b'a', super::MAX_EVENT_LINE_BYTES - 1));
        bytes.extend_from_slice("€\n".as_bytes());
        bytes.extend_from_slice(valid.as_bytes());

        let (tx, rx) = std::sync::mpsc::channel();
        super::forward_event_lines(std::io::Cursor::new(bytes), tx);
        let lines: Vec<String> = rx
            .iter()
            .map(|line| line.expect("a cut code point must not surface as a read error"))
            .collect();
        assert!(
            lines.iter().any(|line| line.trim_end() == valid.trim_end()),
            "the valid lines still arrive ({} lines)",
            lines.len()
        );
        assert!(
            lines.iter().any(|line| line.contains('\u{FFFD}')),
            "the cut code point decodes lossily"
        );
    }
}
