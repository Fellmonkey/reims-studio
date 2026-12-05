//! Live suspend/resume of the running VM through QMP file migration.
//!
//! Suspending pauses the guest, migrates RAM and device state to
//! `suspend.vmstate` (mapped-ram over file channels), seals that file with a
//! metadata record, and only then quits QEMU. Resuming starts QEMU paused with
//! `-incoming defer`, checks that it attached the same media, migrates the
//! state back in and continues the guest. The metadata fingerprint (hardware
//! shape, engine configuration hash, attached media) is validated before any
//! resume launch, so changed settings are reported instead of loading state
//! into a different machine.
//!
//! The shapes and failure handling follow the proven Reims-Go flow: a failed
//! migration while merely paused resumes the guest with `cont`, postmigrate
//! state is never continued on the source, and the sealed pair is published
//! by renaming staged files so a crash cannot expose a half-written pair.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::screen::{QmpStream, connect_unix, expect_success, read_reply, send};

/// File name of the mapped-ram migration snapshot inside the VM directory.
pub(crate) const STATE_FILE: &str = "suspend.vmstate";
/// File name of the metadata record sealed next to the snapshot.
pub(crate) const META_FILE: &str = "suspend.json";
/// Current metadata schema version.
const SCHEMA_VERSION: u32 = 1;
/// Parallel file channels for the migration, as upstream uses on Windows.
const MULTIFD_CHANNELS: u64 = 8;
/// Upper bound for one migration direction; local file migration of a normal
/// guest finishes far sooner, the bound only stops a wedged QEMU forever.
const MIGRATION_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const IO_TIMEOUT: Duration = Duration::from_secs(35);

/// Saved execution state metadata, sealed next to the migration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SuspendInfo {
    /// Schema version of this record.
    pub schema_version: u32,
    /// VM name the snapshot belongs to.
    pub vm_name: String,
    /// Guest RAM at suspend time, in MiB.
    pub ram_mib: u64,
    /// Virtual CPUs at suspend time.
    pub vcpus: u32,
    /// Resolution label at suspend time, e.g. `1920x1080`.
    pub resolution: String,
    /// Graphics mode label at suspend time.
    pub graphics: String,
    /// Disk controller label at suspend time.
    pub disk_bus: String,
    /// Hash of the semantic hardware fingerprint at suspend time. The field
    /// name predates the semantic fingerprint; sealing no longer hashes the
    /// raw `reims-ctl` configuration file, which changes on every
    /// `reims-ctl set` round-trip (extra args, regenerated MAC) and made
    /// previously sealed snapshots unresumable.
    pub config_hash: String,
    /// Engine bundle that produced the snapshot, when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub engine_id: String,
    /// QEMU revision of that bundle, when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub qemu_revision: String,
    /// Attached media paths the snapshot was taken with, sorted.
    pub media: Vec<String>,
    /// Creation time as Unix seconds.
    pub created_at_unix: i64,
    /// Size of the migration file in bytes.
    pub vmstate_size: u64,
}

/// Hardware and configuration fingerprint a suspend/resume must match.
#[derive(Debug, Clone)]
pub(crate) struct SuspendExpectation {
    /// VM name.
    pub vm_name: String,
    /// Guest RAM in MiB.
    pub ram_mib: u64,
    /// Virtual CPUs.
    pub vcpus: u32,
    /// Resolution label.
    pub resolution: String,
    /// Graphics mode label.
    pub graphics: String,
    /// Disk controller label.
    pub disk_bus: String,
    /// Engine bundle the VM runs on.
    pub engine_id: String,
    /// QEMU revision of that bundle.
    pub qemu_revision: String,
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
}

fn meta_path(dir: &Path) -> PathBuf {
    dir.join(META_FILE)
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}.{}", path.to_string_lossy(), suffix))
}

fn non_empty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// Returns the usable `(state, metadata)` pair of a directory, including a
/// staged pair whose publication was interrupted after the state was synced.
pub(crate) fn suspend_files(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let state = state_path(dir);
    let meta = meta_path(dir);
    if non_empty(&meta) && non_empty(&state) {
        return Some((state, meta));
    }
    let meta_tmp = sibling(&meta, "tmp");
    if non_empty(&meta_tmp) {
        if non_empty(&state) {
            return Some((state, meta_tmp));
        }
        let state_tmp = sibling(&state, "tmp");
        if non_empty(&state_tmp) {
            return Some((state_tmp, meta_tmp));
        }
    }
    None
}

/// Whether `dir` holds a complete, resumable suspend snapshot.
pub(crate) fn has_suspend_state(dir: &Path) -> bool {
    suspend_files(dir).is_some()
}

/// Reads the sealed metadata of `dir`, refreshing the state size from disk.
pub(crate) fn read_suspend_info(dir: &Path) -> Option<SuspendInfo> {
    let (state, meta) = suspend_files(dir)?;
    let raw = std::fs::read(&meta).ok()?;
    let mut info: SuspendInfo = serde_json::from_slice(&raw).ok()?;
    if let Ok(meta) = std::fs::metadata(&state) {
        info.vmstate_size = meta.len();
    }
    Some(info)
}

/// Deletes the snapshot, its metadata and any staged leftovers of `dir`.
///
/// # Errors
///
/// Returns the first removal failure other than a missing file.
pub(crate) fn remove_suspend_state(dir: &Path) -> Result<(), String> {
    let state = state_path(dir);
    let meta = meta_path(dir);
    let mut first_error: Option<String> = None;
    for path in [
        meta.clone(),
        sibling(&meta, "tmp"),
        state.clone(),
        sibling(&state, "tmp"),
    ] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                first_error.get_or_insert_with(|| format!("{}: {error}", path.display()));
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Formats Unix seconds as a UTC `YYYY-MM-DD HH:MM:SS` label.
///
/// # Panics
///
/// Never panics; out-of-range values clamp to the Unix epoch label.
pub(crate) fn format_unix_label(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Hinnant's algorithm).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Splits a shell-quoted argument string, honouring single and double quotes.
pub(crate) fn split_args(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut started = false;
    for character in input.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            started = true;
            continue;
        }
        match character {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            character if character.is_whitespace() && !in_single && !in_double => {
                if started || !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            character => {
                current.push(character);
                started = true;
            }
        }
    }
    if started || !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub(crate) fn join_args(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| {
            if token.is_empty()
                || token.chars().any(|character| {
                    character.is_whitespace() || matches!(character, '"' | '\'' | '\\')
                })
            {
                format!("\"{}\"", token.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                token.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Removes `-incoming defer` arguments, leaving every other argument intact.
pub(crate) fn strip_incoming_defer(existing: &str) -> String {
    let tokens = split_args(existing);
    let mut cleaned = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index] == "-incoming" && tokens.get(index + 1).is_some_and(|next| next == "defer")
        {
            index += 2;
            continue;
        }
        if tokens[index] != "-incoming=defer" {
            cleaned.push(tokens[index].clone());
        }
        index += 1;
    }
    join_args(&cleaned)
}

/// Appends `-incoming defer` to an extra-args string, idempotently.
pub(crate) fn merge_incoming_defer(existing: &str) -> String {
    let base = strip_incoming_defer(existing);
    if base.is_empty() {
        String::from("-incoming defer")
    } else {
        format!("{base} -incoming defer")
    }
}

fn execute(
    reader: &mut BufReader<QmpStream>,
    command: &str,
    arguments: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let mut payload = serde_json::json!({ "execute": command });
    if let Some(arguments) = arguments {
        payload["arguments"] = arguments;
    }
    send(reader, &payload)?;
    let reply = read_reply(reader)?;
    expect_success(reply.clone())?;
    Ok(reply
        .get("return")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

fn query_status(reader: &mut BufReader<QmpStream>) -> Result<(bool, String), String> {
    let status = execute(reader, "query-status", None)?;
    let running = status
        .get("running")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let label = status
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok((running, label))
}

fn try_resume_paused(reader: &mut BufReader<QmpStream>) {
    if let Ok((false, label)) = query_status(reader)
        && label == "paused"
    {
        let _ = execute(reader, "cont", None);
    }
}

fn normalize_media_path(name: &str) -> String {
    let name = name.strip_prefix(r"\\?\").unwrap_or(name);
    name.replace('\\', "/")
}

/// Whether a QMP-reported filename is absolute, on either host flavour.
///
/// `Path::is_absolute` follows the build host: on Linux it rejects the
/// Windows paths QEMU reports there in fixtures (and vice versa), which made
/// the resolver join an absolute `C:/vm/disk.qcow2` onto the VM directory
/// and double the prefix. A drive root (`C:/`, `C:\`) or a UNC prefix
/// (`\\server\share`) is absolute regardless of the host; a bare drive
/// prefix (`C:disk.qcow2`) stays relative, as on Windows.
fn media_path_is_absolute(filename: &str) -> bool {
    if Path::new(filename).is_absolute() {
        return true;
    }
    let bytes = filename.as_bytes();
    let drive_root = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\');
    // Rooted on either host (`/vm/x` has no prefix for Windows `is_absolute`,
    // `\\server\share` has no root for Unix), and UNC shares.
    let rooted = filename.starts_with(['/', '\\']);
    drive_root || rooted
}

/// Lists the inserted media of every block device, backing chains included.
///
/// # Errors
///
/// Returns an error when a device has no identifiable backing media or when
/// QEMU reports no media: such a snapshot could not be resumed reliably.
pub(crate) fn attached_files(
    reader: &mut BufReader<QmpStream>,
    vm_dir: &Path,
) -> Result<Vec<String>, String> {
    let devices = execute(reader, "query-block", None)?;
    parse_attached_files(&devices, vm_dir)
}

/// Parses a `query-block` reply into sorted media paths.
///
/// A `json:` image is a QEMU-generated snapshot-mode overlay (for example the
/// installer attached with `snapshot=on`), not a file on disk: the wrapper is
/// skipped and its backing image is the real media. A `json:` image without a
/// backing image is genuinely non-persistent and is rejected.
fn parse_attached_files(devices: &serde_json::Value, vm_dir: &Path) -> Result<Vec<String>, String> {
    let Some(devices) = devices.as_array() else {
        return Err(String::from("QMP query-block returned no device list"));
    };
    let mut paths: Vec<String> = Vec::new();
    for device in devices {
        let Some(inserted) = device.get("inserted").filter(|value| !value.is_null()) else {
            continue;
        };
        let device_name = device
            .get("device")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let backing_declared = inserted
            .get("backing_file")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| !name.is_empty());
        let mut image = inserted.get("image").filter(|value| !value.is_null());
        if image.is_none()
            || (backing_declared
                && image.is_some_and(|img| {
                    img.get("backing-image")
                        .is_none_or(serde_json::Value::is_null)
                }))
        {
            return Err(format!(
                "cannot identify the complete attached disk of {device_name}"
            ));
        }
        while let Some(current) = image {
            let filename = current
                .get("filename")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if filename.is_empty() {
                return Err(format!("block device {device_name} has no filename"));
            }
            if filename.starts_with("json:") {
                image = current
                    .get("backing-image")
                    .filter(|value| !value.is_null());
                if image.is_none() {
                    return Err(format!(
                        "block device {device_name} uses a non-persistent image without a backing file; eject it before suspending"
                    ));
                }
                continue;
            }
            let resolved = if media_path_is_absolute(filename) {
                PathBuf::from(filename)
            } else {
                vm_dir.join(filename)
            };
            paths.push(normalize_media_path(&resolved.to_string_lossy()));
            image = current
                .get("backing-image")
                .filter(|value| !value.is_null());
        }
    }
    if paths.is_empty() {
        return Err(String::from("QEMU reported no attached media"));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn configure_mapped_ram(
    reader: &mut BufReader<QmpStream>,
    direct_io: bool,
) -> Result<bool, String> {
    execute(
        reader,
        "migrate-set-capabilities",
        Some(serde_json::json!({
            "capabilities": [
                {"capability": "mapped-ram", "state": true},
                {"capability": "multifd", "state": true},
            ]
        })),
    )
    .map_err(|error| format!("enable mapped-ram/multifd capabilities: {error}"))?;
    execute(
        reader,
        "migrate-set-parameters",
        Some(serde_json::json!({
            "max-bandwidth": 0,
            "multifd-channels": MULTIFD_CHANNELS,
        })),
    )
    .map_err(|error| format!("set migration parameters: {error}"))?;
    if !direct_io {
        return Ok(false);
    }
    match execute(
        reader,
        "migrate-set-parameters",
        Some(serde_json::json!({ "direct-io": true })),
    ) {
        Ok(_) => Ok(true),
        // Older builds reject the parameter; buffered multifd I/O still works.
        Err(_) => Ok(false),
    }
}

fn file_channels(path: &Path) -> serde_json::Value {
    let filename = path.to_string_lossy().replace('\\', "/");
    serde_json::json!([{
        "channel-type": "main",
        "addr": {"transport": "file", "filename": filename, "offset": 0}
    }])
}

/// Migration progress in permille (0..=1000) from one `query-migrate` reply.
///
/// With mapped-ram, zero pages are skipped so transferred bytes stay below
/// the total; total minus remaining tracks the saved fraction.
fn migrate_permille(info: &serde_json::Value) -> u64 {
    let Some(ram) = info.get("ram") else {
        return 0;
    };
    let total = ram
        .get("total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let remaining = ram
        .get("remaining")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if total == 0 {
        return 0;
    }
    let done = total.saturating_sub(remaining).min(total);
    (done.saturating_mul(1000) / total).min(999)
}

fn wait_migrate_done(
    reader: &mut BufReader<QmpStream>,
    progress: Option<&AtomicU64>,
) -> Result<(), String> {
    let deadline = Instant::now() + MIGRATION_TIMEOUT;
    loop {
        let info = execute(reader, "query-migrate", None)?;
        if let Some(progress) = progress {
            progress.store(migrate_permille(&info), Ordering::Relaxed);
        }
        let status = info
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        match status {
            "completed" => return Ok(()),
            "blocked" => {
                let reasons = info
                    .get("blocked-reasons")
                    .and_then(serde_json::Value::as_array)
                    .map(|reasons| {
                        reasons
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default();
                return Err(format!("migration blocked: {reasons}"));
            }
            "failed" | "cancelled" | "canceled" => {
                let description = info
                    .get("error-desc")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("migration {status}: {description}"));
            }
            _ => {
                if Instant::now() >= deadline {
                    return Err(String::from("migration timed out"));
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

fn seal_suspend(
    dir: &Path,
    tmp_state: &Path,
    media: &[String],
    expected: &SuspendExpectation,
) -> Result<SuspendInfo, String> {
    let meta = std::fs::metadata(tmp_state)
        .map_err(|error| format!("cannot stat the suspend snapshot: {error}"))?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(String::from("suspend snapshot is empty"));
    }
    // Sync before publishing: the staged metadata record is only written once
    // the state file is durable.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(tmp_state)
        .map_err(|error| format!("cannot open the suspend snapshot: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("cannot sync the suspend snapshot: {error}"))?;
    drop(file);

    let fingerprint = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        expected.vm_name,
        expected.ram_mib,
        expected.vcpus,
        expected.resolution,
        expected.graphics,
        expected.disk_bus,
        expected.engine_id,
        expected.qemu_revision,
        media.join(","),
    );
    let config_hash = reims_engine_mgr::sha256_bytes(fingerprint.as_bytes());
    let created_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs().min(i64::MAX as u64) as i64);
    let info = SuspendInfo {
        schema_version: SCHEMA_VERSION,
        vm_name: expected.vm_name.clone(),
        ram_mib: expected.ram_mib,
        vcpus: expected.vcpus,
        resolution: expected.resolution.clone(),
        graphics: expected.graphics.clone(),
        disk_bus: expected.disk_bus.clone(),
        config_hash,
        engine_id: expected.engine_id.clone(),
        qemu_revision: expected.qemu_revision.clone(),
        media: media.to_vec(),
        created_at_unix,
        vmstate_size: meta.len(),
    };
    let meta_tmp = sibling(&meta_path(dir), "tmp");
    let _ = std::fs::remove_file(&meta_tmp);
    let raw = serde_json::to_vec_pretty(&info).map_err(|error| error.to_string())?;
    std::fs::write(&meta_tmp, &raw)
        .map_err(|error| format!("cannot stage suspend metadata: {error}"))?;
    std::fs::rename(tmp_state, state_path(dir))
        .map_err(|error| format!("cannot publish the suspend snapshot: {error}"))?;
    std::fs::rename(&meta_tmp, meta_path(dir))
        .map_err(|error| format!("cannot publish suspend metadata: {error}"))?;
    Ok(info)
}

/// Pauses the VM, migrates its state to `suspend.vmstate.tmp`, seals the pair
/// and quits QEMU. On failure the guest is continued when it is merely paused
/// and the staged file is removed.
///
/// # Errors
///
/// Returns the QMP or publication failure; the disk image is never touched.
pub(crate) fn suspend_to_file(
    socket: &Path,
    dir: &Path,
    expected: &SuspendExpectation,
    progress: &AtomicU64,
) -> Result<SuspendInfo, String> {
    if has_suspend_state(dir) {
        return Err(String::from(
            "previous suspend data still exists; resume or discard it first",
        ));
    }
    let tmp_state = sibling(&state_path(dir), "tmp");
    let _ = std::fs::remove_file(&tmp_state);
    let mut reader = connect_unix(socket, IO_TIMEOUT)?;
    let media = attached_files(&mut reader, dir)?;
    execute(&mut reader, "stop", None)
        .map_err(|error| format!("pause VM before suspend: {error}"))?;
    let (running, label) =
        query_status(&mut reader).map_err(|error| format!("verify paused state: {error}"))?;
    if running {
        return Err(format!("VM remained running after stop (status={label})"));
    }
    let direct_io = configure_mapped_ram(&mut reader, true).inspect_err(|_error| {
        try_resume_paused(&mut reader);
    })?;

    let mut attempt = migrate_once(&mut reader, &tmp_state, progress);
    if direct_io && attempt.is_err() {
        // Buffered file I/O fallback for volumes that reject Win32 direct I/O.
        if let Ok((false, label)) = query_status(&mut reader)
            && label == "paused"
            && execute(
                &mut reader,
                "migrate-set-parameters",
                Some(serde_json::json!({ "direct-io": false })),
            )
            .is_ok()
        {
            attempt = migrate_once(&mut reader, &tmp_state, progress);
        }
    }
    if let Err(error) = attempt {
        try_resume_paused(&mut reader);
        let _ = std::fs::remove_file(&tmp_state);
        return Err(error);
    }

    let info = seal_suspend(dir, &tmp_state, &media, expected)?;
    // The source is in postmigrate state now: never `cont` it, just quit.
    if let Err(error) = execute(&mut reader, "quit", None)
        && !error.to_lowercase().contains("closed")
    {
        return Err(format!("quit QEMU after suspend: {error}"));
    }
    Ok(info)
}

/// Rewrites the engine's migration refusal into an actionable sentence.
fn friendly_migration_error(error: &str) -> String {
    if error.contains("Migration state blocked") || error.contains("migration blocked") {
        String::from(
            "this engine build blocks live migration (reims-graphics-pci); \
             suspend needs a vm-suspend capable engine",
        )
    } else {
        error.to_owned()
    }
}

fn migrate_once(
    reader: &mut BufReader<QmpStream>,
    tmp_state: &Path,
    progress: &AtomicU64,
) -> Result<(), String> {
    execute(
        reader,
        "migrate",
        Some(serde_json::json!({ "channels": file_channels(tmp_state) })),
    )
    .map_err(|error| {
        format!(
            "start suspend migration: {}",
            friendly_migration_error(&error)
        )
    })?;
    wait_migrate_done(reader, Some(progress))
        .map_err(|error| format!("suspend migration: {}", friendly_migration_error(&error)))
}

fn connect_with_retry(socket: &Path, wait: Duration) -> Result<BufReader<QmpStream>, String> {
    let deadline = Instant::now() + wait;
    loop {
        match connect_unix(socket, IO_TIMEOUT) {
            Ok(reader) => return Ok(reader),
            Err(error) => {
                if Instant::now() >= deadline {
                    return Err(error);
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

/// Loads a sealed snapshot into a QEMU started with `-incoming defer` and
/// continues the guest. The caller owns that launch and must quit QEMU on
/// failure; the snapshot files stay untouched so a retry stays possible.
///
/// # Errors
///
/// Returns the QMP failure or a media mismatch against `expected_media`.
pub(crate) fn resume_from_file(
    socket: &Path,
    vm_dir: &Path,
    state: &Path,
    expected_media: &[String],
    progress: &AtomicU64,
) -> Result<(), String> {
    let mut reader = connect_with_retry(socket, Duration::from_secs(30))?;
    let attached = attached_files(&mut reader, vm_dir)?;
    if attached != expected_media {
        return Err(String::from(
            "incoming QEMU opened different media from the saved VM",
        ));
    }
    configure_mapped_ram(&mut reader, false)?;
    execute(
        &mut reader,
        "migrate-incoming",
        Some(serde_json::json!({
            "channels": file_channels(state),
            "exit-on-error": false,
        })),
    )
    .map_err(|error| format!("start snapshot restore: {error}"))?;
    wait_migrate_done(&mut reader, Some(progress))
        .map_err(|error| format!("restore snapshot: {error}"))?;
    execute(&mut reader, "cont", None)
        .map_err(|error| format!("resume VM execution after restore: {error}"))?;
    Ok(())
}

/// Best-effort QMP `quit` for a failed incoming-resume QEMU process.
///
/// # Errors
///
/// Returns the connection or command failure; callers fall back to a
/// `reims-ctl stop`.
pub(crate) fn quit_vm(socket: &Path) -> Result<(), String> {
    let mut reader = connect_unix(socket, Duration::from_secs(10))?;
    match execute(&mut reader, "quit", None) {
        Ok(_) => Ok(()),
        Err(error) if error.to_lowercase().contains("closed") => Ok(()),
        Err(error) => Err(error),
    }
}

/// Shortens a build identifier for mismatch messages.
fn short_id(id: &str) -> String {
    id.chars().take(12).collect()
}

/// Validates a sealed snapshot against the current hardware fingerprint.
///
/// Returns the state file to load and the media it was sealed with.
///
/// # Errors
///
/// Returns every mismatch that blocks a safe resume: unsupported schema,
/// changed size, changed configuration hash, or changed hardware shape.
pub(crate) fn validate_suspend(
    dir: &Path,
    expected: &SuspendExpectation,
) -> Result<(PathBuf, Vec<String>), String> {
    let (state, meta) =
        suspend_files(dir).ok_or_else(|| String::from("no suspend snapshot found"))?;
    let raw =
        std::fs::read(&meta).map_err(|error| format!("cannot read suspend metadata: {error}"))?;
    let info: SuspendInfo =
        serde_json::from_slice(&raw).map_err(|error| format!("parse suspend metadata: {error}"))?;
    if info.schema_version != SCHEMA_VERSION || info.media.is_empty() {
        return Err(String::from("snapshot has no supported VM fingerprint"));
    }
    let state_meta = std::fs::metadata(&state)
        .map_err(|error| format!("cannot stat the suspend snapshot: {error}"))?;
    if !state_meta.is_file() || state_meta.len() == 0 || state_meta.len() != info.vmstate_size {
        return Err(String::from("snapshot file size changed"));
    }
    let mut diffs: Vec<String> = Vec::new();
    if info.ram_mib != expected.ram_mib {
        diffs.push(format!(
            "RAM ({} -> {} MiB)",
            info.ram_mib, expected.ram_mib
        ));
    }
    if info.vcpus != expected.vcpus {
        diffs.push(format!("vCPUs ({} -> {})", info.vcpus, expected.vcpus));
    }
    if info.resolution != expected.resolution {
        diffs.push(format!(
            "resolution ({} -> {})",
            info.resolution, expected.resolution
        ));
    }
    if info.graphics != expected.graphics {
        diffs.push(format!(
            "graphics ({} -> {})",
            info.graphics, expected.graphics
        ));
    }
    if info.disk_bus != expected.disk_bus {
        diffs.push(format!(
            "disk controller ({} -> {})",
            info.disk_bus, expected.disk_bus
        ));
    }
    // The raw reims-ctl configuration file is deliberately not hashed: it
    // changes on every `reims-ctl set` round-trip (extra args are rewritten
    // around a resume, the MAC is regenerated on re-register), which made
    // sealed snapshots unresumable after any such touch. The semantic
    // fields above plus the producing engine/QEMU revisions are the
    // compatibility boundary; older records without them skip these checks.
    if !info.engine_id.is_empty()
        && !expected.engine_id.is_empty()
        && info.engine_id != expected.engine_id
    {
        diffs.push(format!(
            "engine build ({} -> {})",
            short_id(&info.engine_id),
            short_id(&expected.engine_id)
        ));
    }
    if !info.qemu_revision.is_empty()
        && !expected.qemu_revision.is_empty()
        && info.qemu_revision != expected.qemu_revision
    {
        diffs.push(format!(
            "QEMU build ({} -> {})",
            short_id(&info.qemu_revision),
            short_id(&expected.qemu_revision)
        ));
    }
    if !diffs.is_empty() {
        return Err(format!(
            "suspend snapshot is incompatible: {}",
            diffs.join("; ")
        ));
    }
    Ok((state, info.media))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expectation(_dir: &Path) -> SuspendExpectation {
        SuspendExpectation {
            vm_name: String::from("macos-tahoe"),
            ram_mib: 8192,
            vcpus: 4,
            resolution: String::from("1920x1080"),
            graphics: String::from("Reims"),
            disk_bus: String::from("Nvme"),
            engine_id: String::from("win64-test-engine"),
            qemu_revision: String::from("0123456789abcdef0123456789abcdef01234567"),
        }
    }

    #[test]
    fn suspend_pair_requires_both_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        assert!(!has_suspend_state(dir));
        std::fs::write(dir.join(STATE_FILE), b"state").expect("state");
        assert!(!has_suspend_state(dir));
        std::fs::write(dir.join(META_FILE), b"meta").expect("meta");
        assert!(has_suspend_state(dir));
    }

    #[test]
    fn a_staged_pair_is_recovered_after_an_interrupted_publish() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        std::fs::write(dir.join(STATE_FILE), b"state").expect("state");
        std::fs::write(sibling(&meta_path(dir), "tmp"), b"meta").expect("meta tmp");
        let (state, meta) = suspend_files(dir).expect("pair");
        assert_eq!(state.file_name().expect("name"), STATE_FILE);
        assert_eq!(meta.file_name().expect("name"), "suspend.json.tmp");
    }

    #[test]
    fn attached_media_skips_json_snapshot_overlays() {
        let devices = serde_json::json!([{
            "device": "installer",
            "inserted": {
                "backing_file": "installer.img",
                "image": {
                    "filename": "json:{\"driver\":\"raw\",\"file\":{\"driver\":\"file\",\"filename\":\"C:/vm/installer.img\"}}",
                    "backing-image": {"filename": "C:/vm/installer.img"}
                }
            }
        }, {
            "device": "disk",
            "inserted": {"image": {"filename": "C:/vm/disk.qcow2"}}
        }]);
        let paths = parse_attached_files(&devices, Path::new("C:/vm")).expect("parse");
        assert_eq!(paths, ["C:/vm/disk.qcow2", "C:/vm/installer.img"]);

        let bare = serde_json::json!([{
            "device": "installer",
            "inserted": {"image": {"filename": "json:{}"}}
        }]);
        assert!(parse_attached_files(&bare, Path::new("C:/vm")).is_err());
    }

    #[test]
    fn media_path_absoluteness_is_host_independent() {
        assert!(media_path_is_absolute("C:/vm/disk.qcow2"));
        assert!(media_path_is_absolute(r"C:\vm\disk.qcow2"));
        assert!(media_path_is_absolute(r"\\server\share\disk.qcow2"));
        assert!(media_path_is_absolute("/vm/disk.qcow2"));
        assert!(!media_path_is_absolute("disk.qcow2"));
        assert!(!media_path_is_absolute("C:disk.qcow2"));
        assert!(!media_path_is_absolute("vm/disk.qcow2"));
    }

    #[test]
    fn migration_progress_uses_remaining_bytes() {
        let halfway = serde_json::json!({"ram": {"total": 1000, "remaining": 750}});
        assert_eq!(migrate_permille(&halfway), 250);
        let done = serde_json::json!({"ram": {"total": 1000, "remaining": 0}});
        assert_eq!(migrate_permille(&done), 999);
        assert_eq!(migrate_permille(&serde_json::json!({})), 0);
    }

    #[test]
    fn incoming_defer_args_are_merged_idempotently() {
        let once = merge_incoming_defer("-L \"C:/x y/qemu\"");
        assert!(once.ends_with(" -incoming defer"));
        assert_eq!(merge_incoming_defer(&once), once);
        assert_eq!(strip_incoming_defer("-incoming=defer -L x"), "-L x");
        assert_eq!(merge_incoming_defer(""), "-incoming defer");
    }

    #[test]
    fn unix_labels_format_known_epochs() {
        assert_eq!(format_unix_label(0), "1970-01-01 00:00:00");
        assert_eq!(format_unix_label(1_700_000_000), "2023-11-14 22:13:20");
        assert_eq!(format_unix_label(-5), "1970-01-01 00:00:00");
    }

    #[test]
    fn sealed_snapshots_validate_and_detect_config_changes() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let tmp_state = sibling(&state_path(dir), "tmp");
        std::fs::write(&tmp_state, b"vmstate-bytes").expect("state tmp");
        let info = seal_suspend(dir, &tmp_state, &["C:/vm/disk.qcow2".to_owned()], &expected)
            .expect("seal");
        assert_eq!(info.vmstate_size, 13);
        let (state, media) = validate_suspend(dir, &expected).expect("validate");
        assert_eq!(state.file_name().expect("name"), STATE_FILE);
        assert_eq!(media, ["C:/vm/disk.qcow2"]);
        assert!(read_suspend_info(dir).is_some());

        let mut changed = expected.clone();
        changed.ram_mib = 4096;
        let error = validate_suspend(dir, &changed).expect_err("ram change must be rejected");
        assert!(error.contains("RAM"), "{error}");

        let mut changed = expected.clone();
        changed.engine_id = String::from("win64-other-engine");
        let error = validate_suspend(dir, &changed).expect_err("engine change must be rejected");
        assert!(error.contains("engine build"), "{error}");
    }

    #[test]
    fn blocked_migration_errors_name_the_missing_capability() {
        let friendly = friendly_migration_error(
            "QMP rejected the command: {\"class\":\"GenericError\",\"desc\":\"Migration state blocked by reims-graphics-pci\"}",
        );
        assert!(friendly.contains("vm-suspend"));
        assert_eq!(friendly_migration_error("disk full"), "disk full");
    }

    #[cfg(unix)]
    fn bind_qmp_socket(path: &Path) -> std::io::Result<std::os::unix::net::UnixListener> {
        std::os::unix::net::UnixListener::bind(path)
    }

    #[cfg(windows)]
    fn bind_qmp_socket(path: &Path) -> std::io::Result<uds_windows::UnixListener> {
        uds_windows::UnixListener::bind(path)
    }

    /// Minimal QMP peer that plays a successful suspend migration.
    fn serve_suspend<S: std::io::Read + std::io::Write>(
        stream: S,
        disk: &Path,
        executed: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        use std::io::BufRead;
        let mut reader = BufReader::new(stream);
        reader
            .get_mut()
            .write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11}}}}\n")
            .expect("greeting");
        reader.get_mut().flush().expect("flush");
        for _ in 0..24 {
            let mut line = String::new();
            if reader.read_line(&mut line).expect("read command") == 0 {
                break;
            }
            let request: serde_json::Value =
                serde_json::from_str(line.trim()).expect("valid QMP command");
            let command = request["execute"]
                .as_str()
                .expect("command name")
                .to_owned();
            executed
                .lock()
                .expect("executed lock")
                .push(command.clone());
            let reply = match command.as_str() {
                "query-block" => serde_json::json!({
                    "return": [{"device": "disk", "inserted": {"image": {"filename": disk.to_string_lossy()}}}]
                }),
                "query-status" => {
                    serde_json::json!({"return": {"status": "paused", "running": false}})
                }
                "query-migrate" => serde_json::json!({
                    "return": {"status": "completed", "ram": {"total": 1000, "remaining": 0}}
                }),
                "migrate" => {
                    let filename = request["arguments"]["channels"][0]["addr"]["filename"]
                        .as_str()
                        .expect("channel filename");
                    std::fs::write(filename, b"vmstate").expect("write state");
                    serde_json::json!({"return": {}})
                }
                _ => serde_json::json!({"return": {}}),
            };
            reader
                .get_mut()
                .write_all(format!("{reply}\n").as_bytes())
                .expect("reply");
            reader.get_mut().flush().expect("flush reply");
            if command == "quit" {
                break;
            }
        }
    }

    #[test]
    fn fake_qmp_suspend_seals_a_snapshot() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        let socket = dir.join("qmp.sock");
        let listener = bind_qmp_socket(&socket).expect("qmp listener");
        let executed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let server_executed = executed.clone();
        let server_disk = disk.clone();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_suspend(stream, &server_disk, server_executed);
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let info = suspend_to_file(&socket, dir, &expected, &progress).expect("suspend");
        server.join().expect("server thread");
        assert_eq!(info.vmstate_size, 7);
        assert_eq!(info.media, [disk.to_string_lossy().replace('\\', "/")]);
        assert!(state_path(dir).is_file());
        assert!(meta_path(dir).is_file());
        assert_eq!(
            executed.lock().expect("executed").as_slice(),
            [
                "qmp_capabilities",
                "query-block",
                "stop",
                "query-status",
                "migrate-set-capabilities",
                "migrate-set-parameters",
                "migrate-set-parameters",
                "migrate",
                "query-migrate",
                "quit",
            ]
        );
    }

    #[test]
    fn removing_suspend_state_clears_the_pair() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        std::fs::write(dir.join(STATE_FILE), b"state").expect("state");
        std::fs::write(dir.join(META_FILE), b"meta").expect("meta");
        remove_suspend_state(dir).expect("remove");
        assert!(!has_suspend_state(dir));
        remove_suspend_state(dir).expect("remove is idempotent");
    }
}
