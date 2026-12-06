//! Engine catalog handling and macOS installer preparation.

use crate::ActionKind;
use crate::CatalogState;
use crate::InstallerKind;
use crate::InstallerState;
use crate::Message;
use crate::Studio;
use crate::catalog;
use crate::host_setup;
use crate::output;
use crate::selected;
use crate::state::Job;
use crate::ui::theme::Notice;
use iced::Task;
use reims_core::prelude::EngineRelease;
use reims_engine_mgr::Tool;
use reims_engine_mgr::tool;
use std::io::BufRead;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
pub(crate) fn apply_catalog(studio: &mut Studio, result: Result<Vec<EngineRelease>, String>) {
    match result {
        Ok(engines) => {
            studio.selected_engine = engines
                .iter()
                .position(|engine| engine.channel == studio.channel)
                .or(if engines.is_empty() { None } else { Some(0) });
            studio.catalog_state = CatalogState::Remote;
            studio.status = Notice::success(format!(
                "Loaded {} engine build(s) from GitHub release.",
                engines.len()
            ));
            studio
                .logs
                .push(format!("catalog: {} build(s)", engines.len()));
            studio.engines = engines;
        }
        Err(error) => {
            let fallback = catalog::load(&studio.portable_root.join("index.json"));
            match fallback {
                Ok(list) => {
                    studio.engines = list;
                    studio.selected_engine = if studio.engines.is_empty() {
                        None
                    } else {
                        Some(0)
                    };
                    studio.catalog_state = CatalogState::Cached;
                    studio.status =
                        Notice::warning(format!("Offline — showing cached catalog. {error}"));
                }
                Err(_) => {
                    studio.status = Notice::error(format!("Catalog unavailable: {error}"));
                }
            }
            studio.push_log(format!("catalog refresh failed: {error}"));
        }
    }
}

pub(crate) fn start_install(studio: &mut Studio) -> Task<Message> {
    let Some(engine) = selected(studio).cloned() else {
        studio.status = Notice::error("Select an engine before installing it.");
        return Task::none();
    };
    let counter = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    studio.engine_install.counter = counter.clone();
    studio.engine_install.cancel = cancel.clone();
    studio.engine_install.downloaded = 0;
    studio.engine_install.total = engine.archive_size;
    studio.engine_install.installing = true;
    studio.engine_install.failed = false;
    studio.pending_action = Some(Job::start(ActionKind::Install));
    studio.status = Notice::info(format!("Downloading {}...", engine.engine_id));
    studio.toasts.busy(
        "Installing engine",
        Some(format!("Downloading {}", engine.engine_id)),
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
                Err(error) => Err(format!("install task failed: {error}")),
            };
            (engine_id, result)
        },
        |(engine_id, result)| Message::EngineInstalled { engine_id, result },
    )
}

/// Opens a URL in the host's default browser.
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    let result = Command::new("explorer.exe").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let result = Command::new("xdg-open").arg(url).spawn();
    #[cfg(not(any(windows, target_os = "linux")))]
    let result = Command::new("open").arg(url).spawn();
    result.map(|_| ()).map_err(|error| error.to_string())
}

/// Maps the wizard's macOS version to a `reims-util online-installer` version.
pub(crate) fn installer_version(version: &str) -> String {
    let value = version.trim().to_ascii_lowercase();
    let value = value.strip_prefix("macos").unwrap_or(&value).trim();
    let major = value.split('.').next().unwrap_or(value);
    let slug = match major {
        "26" => "tahoe",
        "15" => "sequoia",
        "14" => "sonoma",
        "13" => "ventura",
        "12" => "monterey",
        "11" => "big-sur",
        "10" if value.starts_with("10.15") => "catalina",
        _ if value.is_empty() => "latest",
        _ => value,
    };
    slug.to_owned()
}

/// Starts the automatic installer download on a background task so the GUI
/// stays responsive while Apple's recovery image is fetched and converted.
pub(crate) fn prepare_installer_task(studio: &mut Studio) -> Task<Message> {
    studio.status = Notice::info(format!(
        "Downloading the macOS {} installer...",
        studio.form.macos_version
    ));
    studio.installer.state = InstallerState::Downloading(studio.status.text.clone());
    studio.toasts.busy(
        "Preparing macOS installer",
        Some(String::from("Starting download...")),
    );
    studio.installer.done = Arc::new(AtomicU64::new(0));
    studio.installer.total = Arc::new(AtomicU64::new(0));
    studio.installer.progress = 0;
    studio.installer.progress_total = 0;
    let done_counter = studio.installer.done.clone();
    let total_counter = studio.installer.total.clone();
    let engine_id = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()));
    let (util, img) = match engine_id {
        Some(id) => (
            Some(tool(&studio.portable_root, &id, Tool::ReimsUtil)),
            Some(tool(&studio.portable_root, &id, Tool::QemuImg)),
        ),
        None => (None, None),
    };
    let version = installer_version(&studio.form.macos_version);
    let full_version = studio.form.macos_version.clone();
    let kind = studio.installer.kind;
    let custom = studio.installer.source.clone();
    let installers = studio.portable_root.join("installers");
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    Task::perform(
        async move {
            let outcome = tokio::task::spawn_blocking(move || {
                let (Some(util), Some(img)) = (util, img) else {
                    return Err(String::from("no engine selected for the installer"));
                };
                prepare_installer_sync(InstallerJob {
                    util: &util,
                    img: &img,
                    kind,
                    version: &version,
                    full_version: &full_version,
                    custom: &custom,
                    installers: &installers,
                    vm_dir: &vm_dir,
                    done: &done_counter,
                    total: &total_counter,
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
    pub(crate) installers: &'a Path,
    pub(crate) vm_dir: &'a Path,
    pub(crate) done: &'a AtomicU64,
    pub(crate) total: &'a AtomicU64,
}

/// Runs `reims-util --json` to completion, forwarding progress and returning
/// the image path from its final `done` event.
pub(crate) fn run_with_progress(
    command: &mut Command,
    done: &AtomicU64,
    total: &AtomicU64,
) -> Result<PathBuf, String> {
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run reims-util: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| String::from("cannot read reims-util progress"))?;
    let mut image = None;
    let mut failure = None;
    for line in std::io::BufReader::new(stdout).lines() {
        let line = line.map_err(|error| format!("cannot read reims-util output: {error}"))?;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match value.get("event").and_then(serde_json::Value::as_str) {
            Some("progress") => {
                if let Some(value) = value.get("done").and_then(serde_json::Value::as_u64) {
                    done.store(value, Ordering::Relaxed);
                }
                if let Some(value) = value.get("total").and_then(serde_json::Value::as_u64) {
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
                failure = value
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            _ => {}
        }
    }
    let status = child
        .wait()
        .map_err(|error| format!("cannot wait for reims-util: {error}"))?;
    if let Some(message) = failure {
        return Err(message);
    }
    if !status.success() {
        return Err(format!("reims-util exited with {status}"));
    }
    image.ok_or_else(|| String::from("reims-util produced no installer image"))
}

pub(crate) fn prepare_installer_sync(job: InstallerJob<'_>) -> Result<(), String> {
    let InstallerJob {
        util,
        img,
        kind,
        version,
        full_version,
        custom,
        installers,
        vm_dir,
        done,
        total,
    } = job;
    let dst = vm_dir.join("installer.img");
    if dst.is_file() && std::fs::metadata(&dst).is_ok_and(|meta| meta.len() > 0) {
        return Ok(());
    }
    if !util.is_file() {
        return Err(String::from("engine bundle has no reims-util binary"));
    }
    let source = if kind == InstallerKind::Custom {
        let path = PathBuf::from(custom);
        if !path.is_file() {
            return Err(format!("installer image not found: {}", path.display()));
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
        host_setup::set_portable_env(&mut command, installers.parent().unwrap_or(installers));
        command
            .arg("--json")
            .args([subcommand, requested])
            .arg("-o")
            .arg(installers);
        run_with_progress(&mut command, done, total)?
    };
    if !source.is_file() {
        return Err(format!("installer image not found: {}", source.display()));
    }
    let part = vm_dir.join("installer.img.part");
    if is_udif_dmg(&source)? {
        let mut convert = Command::new(img);
        convert
            .args(["convert", "-p", "-f", "dmg", "-O", "raw"])
            .arg(&source)
            .arg(&part);
        host_setup::no_console_window(&mut convert);
        let result = convert
            .output()
            .map_err(|error| format!("cannot convert the installer: {error}"))?;
        if !result.status.success() {
            return Err(format!(
                "installer conversion failed: {}",
                output::stderr(&result)
            ));
        }
    } else {
        std::fs::copy(&source, &part).map_err(|error| error.to_string())?;
    }
    std::fs::rename(&part, &dst).map_err(|error| error.to_string())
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
