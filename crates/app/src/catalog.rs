//! Reading and presenting the engine catalog shown in the launcher.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::error::{AppError, AppResult};
use crate::fsutil;
use crate::i18n::Translator;
use reims_core::prelude::{
    Channel, EngineIndex, EngineManifest, EngineRelease, HostOs, Validate, load_json, parse_json,
    size,
};
use reims_engine_mgr::{DEFAULT_VM, engine_dir, unpack_tar_zst, verify_archive, vm_dir};

/// Release download root; each channel publishes `engines-<channel>/index.json`.
const INDEX_BASE: &str = "https://github.com/Fellmonkey/reims-studio/releases/download";
/// Refuse absurdly large indexes before parsing them.
const MAX_INDEX_BYTES: usize = 1024 * 1024;

/// Loads engines for the current host from a local `index.json`, newest first.
///
/// # Errors
///
/// Returns the contract error when the index is missing or invalid.
pub fn load(path: &Path) -> Result<Vec<EngineRelease>, String> {
    let index: EngineIndex = load_json(path).map_err(|error| error.to_string())?;
    host_engines(index).map_err(|error| error.to_string())
}

/// Cache file of one channel's index next to the portable executable.
///
/// Every channel keeps its own file (`index-<channel>.json`) so refreshing
/// or switching channels never evicts another channel's catalog.
pub(crate) fn cache_path(root: &Path, channel: Channel) -> PathBuf {
    root.join(format!("index-{channel}.json"))
}

/// Loads one channel's cached catalog.
///
/// Falls back to the master channel's cache, then to the legacy single
/// `index.json` written by older builds, so an upgrade keeps working
/// offline before the first per-channel refresh.
pub(crate) fn load_channel(root: &Path, channel: Channel) -> Result<Vec<EngineRelease>, String> {
    let path = cache_path(root, channel);
    if path.exists() {
        return load(&path);
    }
    if channel != Channel::Master {
        let master = cache_path(root, Channel::Master);
        if master.exists() {
            return load(&master);
        }
    }
    load(&root.join("index.json"))
}

/// Loads every channel's cached catalog merged into one list, newest first.
///
/// # Errors
///
/// Returns the first per-channel error when at least one per-channel cache
/// file exists but is unreadable; without any per-channel file it behaves
/// like [`load_channel`] for master (including the legacy fallback).
pub(crate) fn load_all_channels(root: &Path) -> Result<Vec<EngineRelease>, String> {
    let mut merged: Vec<EngineRelease> = Vec::new();
    let mut seen_any_file = false;
    for channel in [Channel::Master, Channel::Development, Channel::Patched] {
        let path = cache_path(root, channel);
        if path.exists() {
            seen_any_file = true;
            merged.extend(load(&path)?);
        }
    }
    if !seen_any_file {
        return load_channel(root, Channel::Master);
    }
    merged.sort_by(build_newest_first);
    Ok(merged)
}

/// Loads the raw catalog index the headless check should validate against:
/// the preferred channel's cache, then any other channel's, then the legacy
/// single-file cache. The recorded engine may belong to a channel other
/// than the settings channel, so the first readable index wins.
///
/// # Errors
///
/// Returns the preferred channel's load error when no cache file is readable.
pub(crate) fn load_index_any(root: &Path, channel: Channel) -> Result<EngineIndex, String> {
    let mut candidates = vec![cache_path(root, channel)];
    for other in [Channel::Master, Channel::Development, Channel::Patched] {
        let path = cache_path(root, other);
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    }
    candidates.push(root.join("index.json"));
    let mut first_error = String::new();
    for path in &candidates {
        match load_json::<EngineIndex>(path) {
            Ok(index) => return Ok(index),
            Err(error) if first_error.is_empty() => first_error = error.to_string(),
            Err(_) => {}
        }
    }
    Err(first_error)
}

/// Returns true when an engine bundle is present with a matching manifest.
pub(crate) fn engine_is_installed(root: &Path, engine: &EngineRelease) -> bool {
    let path = engine_dir(root, &engine.engine_id).join("manifest.json");
    load_json::<EngineManifest>(&path).is_ok_and(|manifest| manifest.engine_id == engine.engine_id)
}

/// The engine a VM is recorded to use, from its `engine.id` file.
///
/// The catalog alone is not authoritative: a VM switched to a development
/// build has no entry in the master-channel catalog loaded at startup, and
/// forgetting its engine made every Start fail with an empty engine id.
/// The recorded id counts only while its bundle is present on disk.
pub(crate) fn recorded_engine_id(root: &Path, vm_name: &str) -> Option<String> {
    let recorded = std::fs::read_to_string(vm_dir(root, vm_name).join("engine.id")).ok()?;
    let engine_id = recorded.trim().to_owned();
    if engine_id.is_empty() {
        return None;
    }
    let manifest = engine_dir(root, &engine_id).join("manifest.json");
    manifest.is_file().then_some(engine_id)
}

/// Fourteen-digit `YYYYMMDDHHMMSS` timestamp key for one build, preferring
/// the ISO `built_at` published in the index and falling back to the UTC
/// stamp suffix of a `…-20261202T180000Z` engine id. `None` when neither
/// side carries a recognisable timestamp.
fn engine_timestamp_key(built_at: Option<&str>, engine_id: &str) -> Option<String> {
    if let Some(built_at) = built_at {
        let digits: String = built_at.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 14 {
            return Some(digits);
        }
    }
    let suffix = engine_id.rsplit('-').next().unwrap_or_default();
    let bytes = suffix.as_bytes();
    if bytes.len() != 16
        || bytes[8] != b'T'
        || bytes[15] != b'Z'
        || !bytes[..8].iter().all(|b| b.is_ascii_digit())
        || !bytes[9..15].iter().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{}{}", &suffix[..8], &suffix[9..15]))
}

/// Newest-build-first ordering shared by [`load_all_channels`] and
/// [`host_engines`]: `built_at` descending, falling back to `engine_id`
/// descending when either side lacks a timestamp. Equal timestamps stay
/// `Equal`, so the stable sort keeps the input order. (Distinct from
/// [`build_order_cmp`], the ascending comparator update checks use.)
fn build_newest_first(left: &EngineRelease, right: &EngineRelease) -> std::cmp::Ordering {
    match (&right.built_at, &left.built_at) {
        (Some(a), Some(b)) => a.cmp(b),
        _ => right.engine_id.cmp(&left.engine_id),
    }
}

/// Orders two builds for update checks, oldest first: `built_at` first
/// (then id), falling back to the timestamp suffix of the engine id.
/// Returns `None` when neither side is orderable against the other.
fn build_order_cmp(left: &EngineRelease, right: &EngineRelease) -> Option<std::cmp::Ordering> {
    if left.engine_id == right.engine_id {
        return Some(std::cmp::Ordering::Equal);
    }
    if let (Some(a), Some(b)) = (&left.built_at, &right.built_at) {
        return Some(a.cmp(b).then_with(|| left.engine_id.cmp(&right.engine_id)));
    }
    if let (Some(a), Some(b)) = (
        engine_timestamp_key(left.built_at.as_deref(), &left.engine_id),
        engine_timestamp_key(right.built_at.as_deref(), &right.engine_id),
    ) {
        return Some(a.cmp(&b).then_with(|| left.engine_id.cmp(&right.engine_id)));
    }
    None
}

/// Whether a catalog entry's ABI version is one this launcher implements:
/// the inclusive range `1..=LATEST_ABI` the platform adapter accepts.
pub(crate) fn abi_supported(abi_version: u32) -> bool {
    (1..=reims_platform::adapter::LATEST_ABI).contains(&abi_version)
}

/// Whether a catalog entry can be offered, installed or applied by a
/// launcher at `app_version`: its `min_launcher_version` (when present) is
/// met and its ABI version is in the supported range.
pub(crate) fn release_compatible(engine: &EngineRelease, app_version: &str) -> bool {
    !engine.launcher_too_old(app_version) && abi_supported(engine.abi_version)
}

/// Newest subscribed engine build strictly newer than the recorded one.
///
/// `engines` is a merged host catalog (current channel plus any fetched
/// subscription extras); only builds whose channel is in `subscribed` are
/// candidates, so a master build is never offered as a development update
/// unless master itself is subscribed. Strictly newer is decided by build
/// rank against the recorded catalog entry when present, else by the
/// timestamp suffixes of the ids; when the recorded build cannot be
/// ordered (legacy ids), nothing is offered — never a downgrade.
///
/// Candidates this launcher cannot use (`min_launcher_version` above
/// `app_version`, or an ABI outside [`abi_supported`]) are skipped, so the
/// newest *compatible* build is offered; when every newer build is
/// incompatible there is no offer at all.
pub(crate) fn latest_engine_update(
    engines: &[EngineRelease],
    recorded_id: &str,
    subscribed: &[Channel],
    app_version: &str,
) -> Option<EngineRelease> {
    newest_engine_update(engines, recorded_id, subscribed, app_version, true)
}

/// The newest subscribed build that would be offered if compatibility were
/// ignored, when that build is in fact incompatible with `app_version`:
/// the candidate compatibility filtering in [`latest_engine_update`] had to
/// skip. `None` when the newest newer build is compatible (or none exists).
pub(crate) fn skipped_incompatible_engine_update(
    engines: &[EngineRelease],
    recorded_id: &str,
    subscribed: &[Channel],
    app_version: &str,
) -> Option<EngineRelease> {
    let newest = newest_engine_update(engines, recorded_id, subscribed, app_version, false)?;
    (!release_compatible(&newest, app_version)).then_some(newest)
}

fn newest_engine_update(
    engines: &[EngineRelease],
    recorded_id: &str,
    subscribed: &[Channel],
    app_version: &str,
    compatible_only: bool,
) -> Option<EngineRelease> {
    if subscribed.is_empty() {
        return None;
    }
    let mut best: Option<&EngineRelease> = None;
    for candidate in engines.iter().filter(|e| {
        subscribed.contains(&e.channel)
            && e.engine_id != recorded_id
            && (!compatible_only || release_compatible(e, app_version))
    }) {
        best = Some(match best {
            None => candidate,
            Some(current) => match build_order_cmp(candidate, current) {
                Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal) => candidate,
                Some(std::cmp::Ordering::Less) => current,
                None if candidate.engine_id > current.engine_id => candidate,
                None => current,
            },
        });
    }
    let best = best?;
    let recorded = engines.iter().find(|e| e.engine_id == recorded_id);
    let newer = match recorded {
        Some(recorded) => build_order_cmp(best, recorded) == Some(std::cmp::Ordering::Greater),
        None => match (
            engine_timestamp_key(best.built_at.as_deref(), &best.engine_id),
            engine_timestamp_key(None, recorded_id),
        ) {
            (Some(candidate_ts), Some(recorded_ts)) => candidate_ts > recorded_ts,
            _ => false,
        },
    };
    newer.then(|| best.clone())
}

/// Index the UI should preselect: the first unpacked build on `channel`, else
/// the first build on `channel`. Boot and the CLI share this preference so
/// both surfaces start from the same engine.
pub(crate) fn preferred_engine_index(
    engines: &[EngineRelease],
    root: &Path,
    channel: Channel,
) -> Option<usize> {
    engines
        .iter()
        .position(|engine| engine.channel == channel && engine_is_installed(root, engine))
        .or_else(|| engines.iter().position(|engine| engine.channel == channel))
}

/// The installed engine to act on for `vm_name`: the VM's recorded engine
/// when its bundle is present, else the first unpacked build on `channel`.
pub(crate) fn installed_engine_id(
    root: &Path,
    vm_name: &str,
    channel: Channel,
    engines: &[EngineRelease],
) -> Option<String> {
    recorded_engine_id(root, vm_name).or_else(|| {
        engines
            .iter()
            .find(|engine| engine.channel == channel && engine_is_installed(root, engine))
            .map(|engine| engine.engine_id.clone())
    })
}

/// The engine a headless command should target: [`installed_engine_id`]
/// for the default VM, falling back to the first catalog build on `channel`
/// even before it is unpacked (the caller then reports the missing bundle
/// itself).
pub(crate) fn resolve_engine_id(
    root: &Path,
    channel: Channel,
    engines: &[EngineRelease],
) -> Option<String> {
    installed_engine_id(root, DEFAULT_VM, channel, engines).or_else(|| {
        engines
            .iter()
            .find(|engine| engine.channel == channel)
            .map(|engine| engine.engine_id.clone())
    })
}

/// Downloads the release index, caches it locally and returns host engines.
///
/// # Errors
///
/// Returns a network, size or contract error; callers fall back to [`load`].
pub fn fetch(root: &Path, channel: Channel) -> AppResult<Vec<EngineRelease>> {
    let url = index_url(channel);
    let (raw, actual_channel) = match crate::http::get_with_retry(
        &url,
        crate::constants::INDEX_TIMEOUT,
    ) {
        Ok(raw) => (raw, channel),
        Err(error) => {
            let error = error.to_string();
            match master_fallback(channel, &error) {
                Some(fallback) => {
                    let raw = crate::http::get_with_retry(
                        &fallback,
                        crate::constants::INDEX_TIMEOUT,
                    )
                    .map_err(|fallback_error| {
                        AppError::Task(format!(
                            "{channel} catalog unavailable ({error}); {fallback} also failed: {fallback_error}"
                        ))
                    })?;
                    (raw, Channel::Master)
                }
                None => return Err(AppError::Task(format!("{url}: {error}"))),
            }
        }
    };
    let index = parse_index(&raw)?;
    // Cache under the channel actually fetched: a master fallback must not
    // overwrite (or masquerade as) the requested channel's cache file.
    cache(root, actual_channel, raw.as_bytes())?;
    host_engines(index)
}

/// Only `engines-master` is published today. A 404 from another channel means
/// its release was never created, not that the network is down; retry master.
fn master_fallback(channel: Channel, error: &str) -> Option<String> {
    (channel != Channel::Master && error.contains("404")).then(|| index_url(Channel::Master))
}

/// Rejects an implausibly large body before parsing the release index contract.
fn parse_index(raw: &str) -> AppResult<EngineIndex> {
    if raw.len() > MAX_INDEX_BYTES {
        return Err(AppError::Task(String::from("release index is too large")));
    }
    Ok(parse_json(raw, Path::new("release/index.json"))?)
}

/// Release asset for a channel; tags are published as `engines-<channel>`.
fn index_url(channel: Channel) -> String {
    format!("{INDEX_BASE}/engines-{channel}/index.json")
}

/// Writes the downloaded index to the portable folder atomically, under the
/// channel it was fetched from.
fn cache(root: &Path, channel: Channel, raw: &[u8]) -> AppResult<()> {
    std::fs::create_dir_all(root)?;
    fsutil::write_atomic(&cache_path(root, channel), raw)?;
    Ok(())
}

/// Downloads, verifies and unpacks an engine archive into the portable folder.
///
/// `downloaded` is updated as bytes arrive so the UI can show real progress.
///
/// # Errors
///
/// Returns a network, hash or archive error and leaves the partial download
/// in a `.part` file so a retry does not claim the archive is installed.
pub fn install_with_cancel(
    root: &Path,
    engine: &EngineRelease,
    downloaded: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> AppResult<()> {
    // Pre-download refusal: never fetch an archive this launcher cannot use.
    if let Some(reason) = release_incompatibility(engine, env!("CARGO_PKG_VERSION")) {
        return Err(AppError::Task(reason));
    }
    let cache = root.join("cache");
    std::fs::create_dir_all(&cache).map_err(|error| AppError::Task(error.to_string()))?;
    let partial = cache.join(format!("{}.tar.zst.part", engine.engine_id));
    let archive = cache.join(format!("{}.tar.zst", engine.engine_id));

    let agent = crate::http::download_agent(crate::constants::ARCHIVE_TIMEOUT);
    crate::http::download_resumable_verified(
        &agent,
        crate::http::ResumableSpec {
            url: &engine.url,
            partial: &partial,
            dest: &archive,
            expected_total: engine.archive_size,
            expected_sha256: &engine.archive_sha256,
            user_agent: None,
        },
        &downloaded,
        None,
        &cancel,
        |_| {},
        |path| {
            verify_archive(path, &engine.archive_sha256)
                .map_err(|error| AppError::Task(error.to_string()))
        },
    )?;
    let destination = engine_dir(root, &engine.engine_id);
    unpack_tar_zst(&archive, &destination).map_err(|error| AppError::Task(error.to_string()))?;
    // The index is only a claim about the archive; the manifest unpacked
    // from it is what will actually run. Refuse (and remove the partial
    // install, so `engine_is_installed` cannot claim this bundle) when the
    // two disagree or the manifest itself is unusable here.
    verify_unpacked_install(&destination, engine, env!("CARGO_PKG_VERSION"))
}

/// Post-unpack gate for [`install_with_cancel`]: verify the unpacked bundle,
/// and on refusal remove the partial install so no later check mistakes it
/// for a usable engine.
pub(crate) fn verify_unpacked_install(
    destination: &Path,
    engine: &EngineRelease,
    app_version: &str,
) -> AppResult<()> {
    if let Err(error) = verify_unpacked_manifest(destination, engine, app_version) {
        let _ = std::fs::remove_dir_all(destination);
        return Err(error);
    }
    Ok(())
}

/// Why a catalog entry cannot be used by launcher `app_version`, spelled out
/// for the user; `None` when the entry is compatible.
pub(crate) fn release_incompatibility(engine: &EngineRelease, app_version: &str) -> Option<String> {
    if engine.launcher_too_old(app_version) {
        return Some(format!(
            "engine {} requires launcher >= {} (this launcher is {app_version})",
            engine.engine_id,
            engine.min_launcher_version.as_deref().unwrap_or_default(),
        ));
    }
    if !abi_supported(engine.abi_version) {
        return Some(format!(
            "engine {} uses abi_version {}, outside the supported range 1..={}",
            engine.engine_id,
            engine.abi_version,
            reims_platform::adapter::LATEST_ABI,
        ));
    }
    None
}

/// Why an unpacked manifest cannot be used by launcher `app_version`;
/// `None` when it is compatible.
pub(crate) fn manifest_incompatibility(
    manifest: &EngineManifest,
    app_version: &str,
) -> Option<String> {
    if manifest.launcher_too_old(app_version) {
        return Some(format!(
            "engine {} requires launcher >= {} (this launcher is {app_version})",
            manifest.engine_id,
            manifest.min_launcher_version.as_deref().unwrap_or_default(),
        ));
    }
    if !abi_supported(manifest.abi_version) {
        return Some(format!(
            "engine {} uses abi_version {}, outside the supported range 1..={}",
            manifest.engine_id,
            manifest.abi_version,
            reims_platform::adapter::LATEST_ABI,
        ));
    }
    None
}

/// Verifies the bundle unpacked at `destination` against its catalog entry:
/// the manifest must name the same engine, agree on ABI version, and pass
/// the same compatibility checks [`install_with_cancel`] applies before
/// downloading. Unit-testable without a network round trip.
///
/// # Errors
///
/// Returns a task error describing the mismatch or the unreadable manifest.
pub(crate) fn verify_unpacked_manifest(
    destination: &Path,
    engine: &EngineRelease,
    app_version: &str,
) -> AppResult<()> {
    let manifest: EngineManifest = load_json(&destination.join("manifest.json"))
        .map_err(|error| AppError::Task(format!("installed engine manifest: {error}")))?;
    if manifest.engine_id != engine.engine_id {
        return Err(AppError::Task(format!(
            "installed manifest engine_id {} != catalog {}",
            manifest.engine_id, engine.engine_id
        )));
    }
    if manifest.abi_version != engine.abi_version {
        return Err(AppError::Task(format!(
            "installed manifest abi_version {} != catalog {} for {}",
            manifest.abi_version, engine.abi_version, engine.engine_id
        )));
    }
    if let Some(reason) = manifest_incompatibility(&manifest, app_version) {
        return Err(AppError::Task(reason));
    }
    Ok(())
}

/// Filters an index to the current host and sorts newest build first.
///
/// `built_at` is a UTC timestamp and sorts chronologically; older indexes may
/// lack it, so fall back to ``` engine_id (which sorted correctly when every id
/// was the same shape).
fn host_engines(index: EngineIndex) -> AppResult<Vec<EngineRelease>> {
    index.validate()?;
    let host = HostOs::current();
    let mut engines: Vec<EngineRelease> = index
        .engines
        .into_iter()
        .filter(|engine| engine.os == host)
        .collect();
    engines.sort_by(build_newest_first);
    Ok(engines)
}

/// Formats a fourteen-digit `YYYYMMDDHHMMSS` stamp as a localized
/// date-and-time: English reads `Dec 8, 2026, 11:36`, German and Russian
/// `08.12.2026, 11:36`, Spanish/French/Portuguese `08/12/2026, 11:36`, and
/// Arabic keeps ISO order with Eastern Arabic digits. Anything else falls
/// back to unambiguous ISO (`2026-12-08 11:36`).
fn format_stamp14(stamp: &str, tr: &Translator) -> String {
    let (year, month, day, hour, minute) = (
        &stamp[0..4],
        &stamp[4..6],
        &stamp[6..8],
        &stamp[8..10],
        &stamp[10..12],
    );
    match tr.locale().tag() {
        "en" => {
            let month_number: usize = month.parse().unwrap_or(0);
            let day_number: usize = day.parse().unwrap_or(0);
            format!(
                "{} {}, {}, {}:{}",
                tr.format(&format!("month-{month_number}")),
                day_number,
                year,
                hour,
                minute
            )
        }
        "de" | "ru" => format!("{day}.{month}.{year}, {hour}:{minute}"),
        "es" | "fr" | "pt-BR" => format!("{day}/{month}/{year}, {hour}:{minute}"),
        "ar" => tr.digits(&format!("{year}-{month}-{day} {hour}:{minute}")),
        _ => format!("{year}-{month}-{day} {hour}:{minute}"),
    }
}

/// Formats an ISO-8601 timestamp as a localized date-and-time (see
/// [`format_stamp14`]); input without a full date-time stamp is returned
/// unchanged, as with [`human_date`].
pub fn human_datetime(iso: &str, tr: &Translator) -> String {
    let digits: String = iso.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 14 {
        format_stamp14(&digits, tr)
    } else {
        iso.to_owned()
    }
}

/// The `<os>-<channel>` prefix of an engine id (`win64-master`), i.e. the
/// id without its trailing build stamp; ids without a stamp keep their
/// full text.
fn engine_id_prefix(engine_id: &str) -> String {
    match engine_id.rsplit_once('-') {
        Some((prefix, suffix))
            if suffix.len() == 16
                && suffix.as_bytes().get(8) == Some(&b'T')
                && suffix.as_bytes().get(15) == Some(&b'Z') =>
        {
            prefix.to_owned()
        }
        _ => engine_id.to_owned(),
    }
}

/// Human-readable engine name for display: `win64-master от 08.12.2026,
/// 11:36` (the connector and the date follow the active locale). Builds
/// without a recognisable timestamp keep their raw id, so two such builds
/// never collapse into one label.
pub fn engine_label(engine: &EngineRelease, tr: &Translator) -> String {
    match engine_timestamp_key(engine.built_at.as_deref(), &engine.engine_id) {
        Some(stamp) => tr.format_args(
            "engine-built-label",
            Some(&crate::i18n::make_args([
                (
                    "name",
                    crate::i18n::owned_arg(engine_id_prefix(&engine.engine_id)),
                ),
                ("date", crate::i18n::owned_arg(format_stamp14(&stamp, tr))),
            ])),
        ),
        None => engine.engine_id.clone(),
    }
}

/// [`engine_label`] for a bare recorded id (no catalog entry at hand):
/// the prefix and stamp both come from the id itself.
pub fn engine_label_from_id(engine_id: &str, tr: &Translator) -> String {
    match engine_timestamp_key(None, engine_id) {
        Some(stamp) => tr.format_args(
            "engine-built-label",
            Some(&crate::i18n::make_args([
                ("name", crate::i18n::owned_arg(engine_id_prefix(engine_id))),
                ("date", crate::i18n::owned_arg(format_stamp14(&stamp, tr))),
            ])),
        ),
        None => engine_id.to_owned(),
    }
}

/// Returns the compact one-line label used by engine summaries: the human
/// build name plus size and supported macOS range. Host and channel are
/// deliberately not repeated — every catalog on this host is for this host
/// only, and the channel already names the build (and any tab above it).
pub fn line(engine: &EngineRelease, tr: &Translator) -> String {
    tr.format_args(
        "catalog-line",
        Some(&crate::i18n::make_args([
            ("id", crate::i18n::owned_arg(engine_label(engine, tr))),
            ("size", crate::i18n::owned_arg(size(engine.archive_size))),
            ("range", crate::i18n::str_arg(&engine.supported_macos_range)),
        ])),
    )
}

/// Formats an ISO-8601 timestamp into a short human date: `2026-11-27T...`
/// becomes `27 Nov 2026` in English. Unparseable input is returned
/// unchanged. The month abbreviation follows the translator's locale;
/// headless callers pass an English translator to keep CLI output stable.
pub fn human_date(iso: &str, tr: &Translator) -> String {
    let date = iso.split('T').next().unwrap_or(iso);
    let mut parts = date.split('-');
    let year = parts.next().unwrap_or("");
    let month = parts.next().unwrap_or("");
    let day = parts.next().unwrap_or("");
    match month.parse::<usize>() {
        Ok(index) if (1..=12).contains(&index) => {
            format!("{} {} {}", day, tr.format(&format!("month-{index}")), year)
        }
        _ => date.to_owned(),
    }
}

/// Shortens a commit SHA for display: the first eight characters plus an
/// ellipsis, matching the compact copy chips of the engine detail card.
pub fn short_sha(sha: &str) -> String {
    let count = sha.chars().count();
    if count <= 8 {
        sha.to_owned()
    } else {
        let head: String = sha.chars().take(8).collect();
        format!("{head}…")
    }
}

/// One commit entry parsed from the generated changelog Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitEntry {
    /// Short commit SHA.
    pub sha: String,
    /// Author date as published by GitHub.
    pub date: String,
    /// First line of the commit message.
    pub subject: String,
    /// Remaining commit message lines.
    pub body: String,
}

/// Parses `## <sha> · <date>` sections into accordion entries.
pub fn parse_changelog(raw: &str) -> Vec<CommitEntry> {
    let mut entries = Vec::new();
    let mut current: Option<CommitEntry> = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            let (sha, date) = rest.split_once(" · ").unwrap_or((rest, ""));
            current = Some(CommitEntry {
                sha: sha.trim().to_string(),
                date: date.trim().to_string(),
                subject: String::new(),
                body: String::new(),
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(subject) = line.strip_prefix("### ") {
                entry.subject = subject.trim().to_string();
            } else if entry.subject.is_empty() && line.trim().is_empty() {
                continue;
            } else {
                if !entry.body.is_empty() {
                    entry.body.push('\n');
                }
                entry.body.push_str(line);
            }
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    entries.retain(|entry| !entry.sha.is_empty() && !entry.sha.starts_with('#'));
    entries
}

/// Returns the prepared AI summary of a generated changelog, if it has one.
///
/// Only an explicit `### Summary` section above the first `## ` commit
/// heading counts. The generated header (`Generated:`, `Build:`, …) is not
/// a summary, and neither is its absence — both used to leak the header
/// into the UI under an "AI summary" badge.
pub fn changelog_summary(raw: &str) -> Option<String> {
    let mut summary: Vec<&str> = Vec::new();
    let mut inside = false;
    for line in raw.lines() {
        if line.starts_with("## ") {
            break;
        }
        if line.trim() == "### Summary" {
            inside = true;
            continue;
        }
        if inside {
            summary.push(line);
        }
    }
    if !inside {
        return None;
    }
    let text = summary.join("\n").trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Returns the release page for an engine's download URL.
pub fn release_url(engine: &EngineRelease) -> Option<String> {
    let marker = "/releases/download/";
    let (prefix, rest) = engine.url.split_once(marker)?;
    let tag = rest.split('/').next()?;
    if tag.is_empty() {
        return None;
    }
    Some(format!("{prefix}/releases/tag/{tag}"))
}

/// Returns true when an engine build advertises support for a macOS version.
pub fn supports_macos(engine: &EngineRelease, version: &str) -> bool {
    let range = engine.supported_macos_range.trim();
    if let Some(minimum) = range.strip_suffix('+') {
        let parse = |value: &str| -> Option<(u32, u32)> {
            let mut parts = value.trim().split('.');
            let major = parts.next()?.parse().ok()?;
            let minor = parts.next().unwrap_or("0").parse().ok()?;
            Some((major, minor))
        };
        match (parse(minimum), parse(version)) {
            (Some(min), Some(got)) => got >= min,
            _ => false,
        }
    } else {
        range.eq_ignore_ascii_case(version.trim())
    }
}

#[cfg(test)]
mod tests {
    use crate::catalog::MAX_INDEX_BYTES;
    use crate::catalog::changelog_summary;
    use crate::catalog::fetch;
    use crate::catalog::host_engines;
    use crate::catalog::index_url;
    use crate::catalog::install_with_cancel;
    use crate::catalog::installed_engine_id;
    use crate::catalog::load;
    use crate::catalog::master_fallback;
    use crate::catalog::parse_changelog;
    use crate::catalog::parse_index;
    use crate::catalog::preferred_engine_index;
    use crate::catalog::release_url;
    use crate::catalog::resolve_engine_id;
    use crate::catalog::supports_macos;
    use reims_core::prelude::Channel;
    use reims_core::prelude::EngineIndex;
    use reims_core::prelude::EngineRelease;
    use reims_core::prelude::HostOs;
    use reims_engine_mgr::DEFAULT_VM;
    use std::fs::File;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    #[test]
    fn changelog_summary_is_split_from_commit_sections() {
        let raw = "# Engine build — AI summary\n\nRange: `a` → HEAD\n\n### Summary\n\nOne big change.\n\nMore detail.\n\n## abc1234 · 2026-11-28\n\n### A commit\n\nBody.\n";
        assert_eq!(
            changelog_summary(raw),
            Some(String::from("One big change.\n\nMore detail."))
        );
        assert_eq!(parse_changelog(raw).len(), 1);
    }

    #[test]
    fn generated_header_is_not_a_summary() {
        // The automatic generator's header must not leak into the summary
        // box: without an explicit ### Summary section there is none.
        let raw = "# Engine changelog\nGenerated: 2026-11-28T00:00:00+00:00\nBuild: 20261128T000000Z\nRange: a..b\nRepository: owner/repo\n\n_Engine commits since abc123_\n\n## abc123 · 2026-11-27T12:00:00Z\n### Fix\n";
        assert_eq!(changelog_summary(raw), None);
        // Summary after the first commit section does not count either.
        let late = format!("{raw}\n### Summary\n\nToo late.\n");
        assert_eq!(changelog_summary(&late), None);
        // An empty range with only the no-commits line has no summary.
        assert_eq!(
            changelog_summary("# Engine changelog\n\nNo engine commits in this range.\n"),
            None
        );
    }

    #[test]
    fn channel_caches_are_separate_files() {
        assert_eq!(
            crate::catalog::cache_path(Path::new("/portable"), Channel::Master)
                .file_name()
                .expect("file name"),
            "index-master.json"
        );
        assert!(
            crate::catalog::cache_path(Path::new("/portable"), Channel::Patched)
                .ends_with("index-patched.json")
        );
    }

    #[test]
    fn unpublished_channels_fall_back_to_master_index() {
        let not_found = "download failed: http status: 404";
        for channel in [Channel::Development, Channel::Patched] {
            assert_eq!(
                master_fallback(channel, not_found),
                Some(String::from(
                    "https://github.com/Fellmonkey/reims-studio/releases/download/engines-master/index.json"
                )),
                "{channel}"
            );
        }
        assert!(master_fallback(Channel::Master, not_found).is_none());
        assert!(master_fallback(Channel::Development, "download failed: dns error").is_none());
    }

    #[test]
    fn every_channel_has_its_own_release_asset() {
        assert_eq!(
            index_url(Channel::Master),
            "https://github.com/Fellmonkey/reims-studio/releases/download/engines-master/index.json"
        );
        assert!(index_url(Channel::Patched).contains("/engines-patched/"));
        assert!(index_url(Channel::Development).contains("/engines-development/"));
    }

    #[test]
    #[ignore = "requires network access to the published release"]
    fn fetches_the_real_release_index() {
        let directory = tempfile::tempdir().expect("temp dir");
        let engines = fetch(directory.path(), Channel::Master).expect("fetch release index");
        assert!(!engines.is_empty());
        assert!(directory.path().join("index-master.json").exists());
    }

    #[test]
    #[ignore = "requires network and downloads a real engine archive"]
    fn installs_a_real_engine_archive() {
        let directory = tempfile::tempdir().expect("temp dir");
        let engines = fetch(directory.path(), Channel::Master).expect("fetch index");
        let engine = engines
            .into_iter()
            .find(|engine| engine.os == HostOs::current())
            .expect("host engine");
        let counter = Arc::new(AtomicU64::new(0));
        install_with_cancel(
            directory.path(),
            &engine,
            counter.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("install engine");
        assert!(counter.load(Ordering::Relaxed) > 0);
        let bundle = reims_engine_mgr::engine_dir(directory.path(), &engine.engine_id);
        assert!(bundle.join("manifest.json").exists());
        // On Unix the archive's executable bits must survive the unpack or
        // every bundled tool fails to spawn with EACCES. The unit-level
        // fixture in reims-engine-mgr's unpack tests pins the exact modes;
        // here we only require any bundled tool present to be executable.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mut checked = false;
            for tool in [
                reims_engine_mgr::Tool::Qemu,
                reims_engine_mgr::Tool::QemuImg,
                reims_engine_mgr::Tool::ReimsCtl,
                reims_engine_mgr::Tool::ReimsUtil,
            ] {
                let path = bundle.join("bin").join(tool.file_name());
                if let Ok(metadata) = std::fs::metadata(&path) {
                    checked = true;
                    assert_ne!(
                        metadata.permissions().mode() & 0o111,
                        0,
                        "{} must be executable after unpack",
                        path.display()
                    );
                }
            }
            assert!(checked, "real engine archive shipped no bin tools");
        }
    }

    #[test]
    fn changelog_sections_become_commit_entries() {
        let raw = "# Engine changelog\nGenerated: 2026-11-28T00:00:00+00:00\n\n## abc123 · 2026-11-27T12:00:00Z\n### Fix video decode\n\nBody line one.\nBody line two.\n\n## def456 · 2026-11-26T12:00:00Z\n### Update QEMU\n";
        let entries = parse_changelog(raw);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].sha, "abc123");
        assert_eq!(entries[0].subject, "Fix video decode");
        assert_eq!(entries[0].body, "Body line one.\nBody line two.\n");
        assert_eq!(entries[1].subject, "Update QEMU");
    }

    #[test]
    fn release_url_points_to_the_tag_page() {
        let mut engine = engine("win64-master-a", HostOs::Windows);
        engine.url = String::from(
            "https://github.com/owner/repo/releases/download/engines-master/a.tar.zst",
        );
        assert_eq!(
            release_url(&engine).as_deref(),
            Some("https://github.com/owner/repo/releases/tag/engines-master")
        );
    }

    #[test]
    fn macos_range_filters_builds() {
        let mut engine = engine("win64-master-a", HostOs::Windows);
        assert!(supports_macos(&engine, "26.4"));
        assert!(supports_macos(&engine, "27.1"));
        assert!(!supports_macos(&engine, "26.3"));
        engine.supported_macos_range = String::from("26.4");
        assert!(supports_macos(&engine, "26.4"));
        assert!(!supports_macos(&engine, "26.5"));
    }

    fn engine(id: &str, os: HostOs) -> EngineRelease {
        let mut engine = reims_testkit::release();
        engine.engine_id = String::from(id);
        engine.os = os;
        engine.channel = Channel::Master;
        engine.archive_sha256 = "a".repeat(64);
        engine.archive_size = 1;
        engine.url = String::from("https://example.invalid/a.tar.zst");
        engine
    }

    fn engine_at(id: &str, channel: Channel, built_at: Option<&str>) -> EngineRelease {
        let mut engine = engine(id, HostOs::current());
        engine.channel = channel;
        engine.built_at = built_at.map(ToOwned::to_owned);
        engine
    }

    #[test]
    fn engine_labels_read_as_name_from_date_per_locale() {
        let engine = engine_at(
            "win64-master-20261208T113654Z",
            Channel::Master,
            Some("2026-12-08T11:36:54Z"),
        );
        let russian = crate::i18n::Translator::new(crate::i18n::Locale::RUSSIAN);
        assert_eq!(
            crate::catalog::engine_label(&engine, &russian),
            "win64-master от 08.12.2026, 11:36"
        );
        let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(
            crate::catalog::engine_label(&engine, &english),
            "win64-master from Dec 8, 2026, 11:36"
        );
        // A bare recorded id carries the same label (stamp parsed from id).
        assert_eq!(
            crate::catalog::engine_label_from_id("win64-master-20261208T113654Z", &russian),
            "win64-master от 08.12.2026, 11:36"
        );
        // Arabic keeps ISO order with Eastern Arabic digits.
        let arabic =
            crate::i18n::Translator::new(crate::i18n::Locale::from_tag("ar").expect("arabic"));
        assert_eq!(
            crate::catalog::human_datetime("2026-12-08T11:36:54Z", &arabic),
            "٢٠٢٦-١٢-٠٨ ١١:٣٦"
        );
        // No parseable stamp: the raw id survives untouched.
        assert_eq!(
            crate::catalog::engine_label_from_id("win64-master-test", &russian),
            "win64-master-test"
        );
        // Date-only input falls back unchanged, like human_date.
        assert_eq!(
            crate::catalog::human_datetime("2026-12-08", &russian),
            "2026-12-08"
        );
    }

    #[test]
    fn engine_update_offers_only_subscribed_channels_newest_first() {
        let recorded = engine_at(
            "win64-development-20261201T000000Z",
            Channel::Development,
            Some("2026-12-01T00:00:00Z"),
        );
        let master_newer = engine_at(
            "win64-master-20261203T000000Z",
            Channel::Master,
            Some("2026-12-03T00:00:00Z"),
        );
        let dev_newer = engine_at(
            "win64-development-20261202T000000Z",
            Channel::Development,
            Some("2026-12-02T00:00:00Z"),
        );
        let engines = vec![recorded.clone(), master_newer, dev_newer.clone()];
        // Master-only subscription offers the master build even though the
        // recorded build is development: the filter is the subscription.
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some("win64-master-20261203T000000Z".to_owned())
        );
        // Development-only must not be handed the master build (master
        // fallback trap): the newest *development* build wins instead.
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Development],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some(dev_newer.engine_id.clone())
        );
        // Both subscribed: the overall newest across channels.
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master, Channel::Development],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some("win64-master-20261203T000000Z".to_owned())
        );
        // Unsubscribed from everything: no offers.
        assert!(
            crate::catalog::latest_engine_update(&engines, &recorded.engine_id, &[], "0.6.0")
                .is_none()
        );
        // Patched-only subscription with no patched builds: no offers.
        assert!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Patched],
                "0.6.0",
            )
            .is_none()
        );
    }

    #[test]
    fn engine_update_never_offers_a_downgrade_or_the_recorded_build() {
        let recorded = engine_at(
            "win64-master-20261205T000000Z",
            Channel::Master,
            Some("2026-12-05T00:00:00Z"),
        );
        let older = engine_at(
            "win64-master-20261201T000000Z",
            Channel::Master,
            Some("2026-12-01T00:00:00Z"),
        );
        let engines = vec![recorded.clone(), older];
        assert!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0"
            )
            .is_none(),
            "an older build is never an update"
        );
        assert!(
            crate::catalog::latest_engine_update(
                std::slice::from_ref(&recorded),
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .is_none(),
            "the recorded build itself is not an update"
        );
    }

    #[test]
    fn engine_update_falls_back_to_id_timestamps_when_recorded_is_absent() {
        let newer = engine_at(
            "win64-master-20261203T000000Z",
            Channel::Master,
            Some("2026-12-03T00:00:00Z"),
        );
        let engines = vec![newer];
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                "win64-master-20261201T000000Z",
                &[Channel::Master],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some("win64-master-20261203T000000Z".to_owned())
        );
        assert!(
            crate::catalog::latest_engine_update(
                &engines,
                "win64-master-20261209T000000Z",
                &[Channel::Master],
                "0.6.0",
            )
            .is_none(),
            "a recorded build newer than every candidate is not downgraded"
        );
        assert!(
            crate::catalog::latest_engine_update(
                &engines,
                "win64-master-test",
                &[Channel::Master],
                "0.6.0"
            )
            .is_none(),
            "an unorderable recorded id never produces a guessed update"
        );
    }

    #[test]
    fn engine_update_uses_id_order_without_built_at() {
        let recorded = engine_at("win64-master-20261201T000000Z", Channel::Master, None);
        let newer = engine_at("win64-master-20261204T000000Z", Channel::Master, None);
        let engines = vec![recorded.clone(), newer];
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0"
            )
            .map(|e| e.engine_id),
            Some("win64-master-20261204T000000Z".to_owned())
        );
    }

    #[test]
    fn engine_update_skips_incompatible_newest_and_offers_next_compatible() {
        let recorded = engine_at(
            "win64-master-20261201T000000Z",
            Channel::Master,
            Some("2026-12-01T00:00:00Z"),
        );
        // Boundary: a minimum exactly equal to the launcher version is
        // compatible and must be offered.
        let mut compatible_next = engine_at(
            "win64-master-20261202T000000Z",
            Channel::Master,
            Some("2026-12-02T00:00:00Z"),
        );
        compatible_next.min_launcher_version = Some(String::from("0.6.0"));
        let mut incompatible_newest = engine_at(
            "win64-master-20261203T000000Z",
            Channel::Master,
            Some("2026-12-03T00:00:00Z"),
        );
        incompatible_newest.min_launcher_version = Some(String::from("0.7.0"));
        let engines = vec![
            recorded.clone(),
            compatible_next.clone(),
            incompatible_newest.clone(),
        ];
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some(compatible_next.engine_id.clone()),
            "the newest compatible build is offered, not the incompatible newest"
        );
        assert_eq!(
            crate::catalog::skipped_incompatible_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some(incompatible_newest.engine_id.clone()),
            "the skipped newest build is reported for the log line"
        );
        // A launcher new enough for the newest build offers it and skips
        // nothing.
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.7.0",
            )
            .map(|e| e.engine_id),
            Some(incompatible_newest.engine_id.clone())
        );
        assert!(
            crate::catalog::skipped_incompatible_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.7.0",
            )
            .is_none()
        );
    }

    #[test]
    fn engine_update_all_incompatible_offers_nothing() {
        let recorded = engine_at(
            "win64-master-20261201T000000Z",
            Channel::Master,
            Some("2026-12-01T00:00:00Z"),
        );
        let mut newer = engine_at(
            "win64-master-20261202T000000Z",
            Channel::Master,
            Some("2026-12-02T00:00:00Z"),
        );
        newer.min_launcher_version = Some(String::from("99.0.0"));
        let engines = vec![recorded.clone(), newer.clone()];
        assert!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .is_none(),
            "no compatible newer build means no offer"
        );
        assert_eq!(
            crate::catalog::skipped_incompatible_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some(newer.engine_id)
        );
    }

    #[test]
    fn engine_update_skips_abi_out_of_range() {
        let recorded = engine_at(
            "win64-master-20261201T000000Z",
            Channel::Master,
            Some("2026-12-01T00:00:00Z"),
        );
        let compatible_next = engine_at(
            "win64-master-20261202T000000Z",
            Channel::Master,
            Some("2026-12-02T00:00:00Z"),
        );
        let mut future_abi = engine_at(
            "win64-master-20261203T000000Z",
            Channel::Master,
            Some("2026-12-03T00:00:00Z"),
        );
        future_abi.abi_version = reims_platform::adapter::LATEST_ABI + 1;
        let engines = vec![
            recorded.clone(),
            compatible_next.clone(),
            future_abi.clone(),
        ];
        assert_eq!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some(compatible_next.engine_id.clone())
        );
        assert_eq!(
            crate::catalog::skipped_incompatible_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .map(|e| e.engine_id),
            Some(future_abi.engine_id.clone())
        );
        // ABI 0 is below the supported range too.
        let mut legacy_abi = compatible_next.clone();
        legacy_abi.abi_version = 0;
        let engines = vec![recorded.clone(), legacy_abi];
        assert!(
            crate::catalog::latest_engine_update(
                &engines,
                &recorded.engine_id,
                &[Channel::Master],
                "0.6.0",
            )
            .is_none()
        );
    }

    #[test]
    fn host_engines_filters_and_sorts_newest_first() {
        let host = HostOs::current();
        let other = if host == HostOs::Windows {
            HostOs::Linux
        } else {
            HostOs::Windows
        };
        let index = EngineIndex {
            schema_version: 1,
            engines: vec![
                engine("host-master-aaa", host),
                engine("host-master-zzz", host),
                engine("host-development-mmm", host),
                engine("other-master-bbb", other),
            ],
        };
        let engines = host_engines(index).expect("host engines");
        let ids: Vec<&str> = engines.iter().map(|e| e.engine_id.as_str()).collect();
        assert_eq!(
            ids,
            ["host-master-zzz", "host-master-aaa", "host-development-mmm"]
        );
        assert!(engines.iter().all(|engine| engine.os == host));
        let mut descending = ids.clone();
        descending.sort_by(|left, right| right.cmp(left));
        assert_eq!(ids, descending);
    }

    fn write_installed_bundle(root: &Path, engine_id: &str) {
        let dir = root.join("engines").join(engine_id);
        std::fs::create_dir_all(&dir).expect("bundle dir");
        let mut manifest = reims_testkit::manifest();
        manifest.engine_id = String::from(engine_id);
        manifest.channel = Channel::Master;
        manifest.video_prop_name = None;
        manifest.ovmf_code_size = 1;
        manifest.va_driver_name = None;
        manifest.va_drivers_relpath = None;
        manifest.files =
            std::collections::BTreeMap::from([(String::from("bin/qemu"), "a".repeat(64))]);
        manifest.guest_kexts = Vec::new();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&manifest).expect("manifest json"),
        )
        .expect("write manifest");
    }

    fn write_bundle_manifest(root: &Path, manifest: &reims_core::prelude::EngineManifest) {
        let dir = root.join("engines").join(&manifest.engine_id);
        std::fs::create_dir_all(&dir).expect("bundle dir");
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(manifest).expect("manifest json"),
        )
        .expect("write manifest");
    }

    fn bundle_manifest(engine_id: &str) -> reims_core::prelude::EngineManifest {
        let mut manifest = reims_testkit::manifest();
        manifest.engine_id = String::from(engine_id);
        manifest.channel = Channel::Master;
        manifest.video_prop_name = None;
        manifest.ovmf_code_size = 1;
        manifest.va_driver_name = None;
        manifest.va_drivers_relpath = None;
        manifest.files =
            std::collections::BTreeMap::from([(String::from("bin/qemu"), "a".repeat(64))]);
        manifest.guest_kexts = Vec::new();
        manifest
    }

    #[test]
    fn verify_unpacked_manifest_accepts_a_matching_compatible_bundle() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let release = engine("win64-master-20261202T000000Z", HostOs::current());
        let mut manifest = bundle_manifest(&release.engine_id);
        manifest.min_launcher_version = Some(String::from("0.6.0"));
        write_bundle_manifest(root, &manifest);
        let destination = root.join("engines").join(&release.engine_id);
        crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
            .expect("matching bundle at the boundary version verifies");
    }

    #[test]
    fn verify_unpacked_manifest_refuses_mismatched_or_incompatible_bundles() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let release = engine("win64-master-20261202T000000Z", HostOs::current());
        let destination = root.join("engines").join(&release.engine_id);

        // The catalog entry is compatible, the manifest inside the archive
        // is not: this is the post-unpack mismatch install must refuse.
        let mut manifest = bundle_manifest(&release.engine_id);
        manifest.min_launcher_version = Some(String::from("99.0.0"));
        write_bundle_manifest(root, &manifest);
        let error = crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
            .expect_err("manifest requiring launcher 99 must be refused");
        assert!(
            error.to_string().contains("requires launcher >= 99.0.0"),
            "{error}"
        );

        // A manifest naming a different engine is refused.
        let other = bundle_manifest("win64-master-different");
        write_bundle_manifest(root, &other);
        // Write it where the release's bundle would be unpacked.
        std::fs::create_dir_all(&destination).expect("bundle dir");
        std::fs::write(
            destination.join("manifest.json"),
            serde_json::to_string(&other).expect("manifest json"),
        )
        .expect("write manifest");
        let error = crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
            .expect_err("a foreign manifest must be refused");
        assert!(error.to_string().contains("engine_id"), "{error}");

        // A manifest disagreeing with the catalog on ABI is refused.
        let mut manifest = bundle_manifest(&release.engine_id);
        manifest.abi_version = reims_platform::adapter::LATEST_ABI + 1;
        write_bundle_manifest(root, &manifest);
        let error = crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
            .expect_err("an ABI mismatch must be refused");
        assert!(error.to_string().contains("abi_version"), "{error}");

        // A missing manifest is refused, not treated as compatible.
        let empty = root.join("engines").join("win64-master-empty");
        std::fs::create_dir_all(&empty).expect("bundle dir");
        let mut missing = release.clone();
        missing.engine_id = String::from("win64-master-empty");
        let error = crate::catalog::verify_unpacked_manifest(&empty, &missing, "0.6.0")
            .expect_err("a missing manifest must be refused");
        assert!(error.to_string().contains("manifest"), "{error}");
    }

    #[test]
    fn install_refuses_incompatible_release_before_downloading() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();

        let mut future = engine("win64-master-future", HostOs::current());
        future.min_launcher_version = Some(String::from("99.0.0"));
        let error = install_with_cancel(
            root,
            &future,
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        )
        .expect_err("a too-new minimum must refuse before any download");
        assert!(
            error.to_string().contains("requires launcher >= 99.0.0"),
            "{error}"
        );
        assert!(
            !root
                .join("cache")
                .join("win64-master-future.tar.zst.part")
                .exists(),
            "nothing was downloaded"
        );

        let mut future_abi = engine("win64-master-future-abi", HostOs::current());
        future_abi.abi_version = reims_platform::adapter::LATEST_ABI + 1;
        let error = install_with_cancel(
            root,
            &future_abi,
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        )
        .expect_err("an out-of-range ABI must refuse before any download");
        assert!(error.to_string().contains("abi_version"), "{error}");
    }

    #[test]
    fn resolve_prefers_recorded_then_installed_then_any_channel_build() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let host = HostOs::current();
        let mut plain = engine("win64-master-plain", host);
        let installed = engine("win64-master-installed", host);
        let mut dev = engine("win64-development-new", host);
        dev.channel = Channel::Development;
        plain.channel = Channel::Master;
        let engines = vec![plain, installed, dev];
        write_installed_bundle(root, "win64-master-installed");

        // preference: installed build on the channel beats the earlier plain one
        assert_eq!(
            preferred_engine_index(&engines, root, Channel::Master),
            Some(1)
        );
        assert_eq!(
            resolve_engine_id(root, Channel::Master, &engines).as_deref(),
            Some("win64-master-installed")
        );
        // nothing installed/requested on Development falls back to its first build
        assert_eq!(
            resolve_engine_id(root, Channel::Development, &engines).as_deref(),
            Some("win64-development-new")
        );

        // a recorded engine (bundle present) wins over every catalog entry,
        // even with an empty catalog slice
        let vm_dir = root.join("vms").join(DEFAULT_VM);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("engine.id"), "win64-master-installed\n").expect("engine.id");
        assert_eq!(
            resolve_engine_id(root, Channel::Master, &[]).as_deref(),
            Some("win64-master-installed")
        );

        // The recorded engine follows the named VM, not the default one:
        // boot can bind to another running VM and must act through its engine.
        write_installed_bundle(root, "win64-master-other");
        let other_dir = root.join("vms").join("other-vm");
        std::fs::create_dir_all(&other_dir).expect("vm dir");
        std::fs::write(other_dir.join("engine.id"), "win64-master-other\n").expect("engine.id");
        assert_eq!(
            installed_engine_id(root, "other-vm", Channel::Master, &[]).as_deref(),
            Some("win64-master-other")
        );
        assert_eq!(
            installed_engine_id(root, DEFAULT_VM, Channel::Master, &[]).as_deref(),
            Some("win64-master-installed")
        );
    }

    #[test]
    fn load_rejects_broken_index() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("index.json");
        assert!(load(&path).is_err(), "missing index must fail");
        std::fs::write(&path, b"{ not json").expect("write index");
        assert!(load(&path).is_err(), "truncated index must fail");
        std::fs::write(
            &path,
            br#"{"schema_version":1,"engines":[{"engine_id":"nope","os":"windows","channel":"master","abi_version":1,"archive_sha256":"short","archive_size":1,"url":"http://insecure","supported_macos_range":"26.4+"}]}"#,
        )
        .expect("write index");
        assert!(load(&path).is_err(), "invalid contract must fail");
    }

    #[test]
    fn fetch_rejects_oversized_index() {
        let oversized = "x".repeat(MAX_INDEX_BYTES + 1);
        let error = parse_index(&oversized).expect_err("oversized index");
        assert!(error.to_string().contains("too large"), "{error}");
        let boundary = "x".repeat(MAX_INDEX_BYTES);
        let error = parse_index(&boundary).expect_err("garbage index at the size limit");
        assert!(!error.to_string().contains("too large"), "{error}");
        assert!(parse_index(r#"{"schema_version":1,"engines":[]}"#).is_ok());
    }

    #[test]
    fn install_cancel_leaves_part_file_and_reports() {
        let directory = tempfile::tempdir().expect("temp dir");
        let partial = directory.path().join("win64-master-a.tar.zst.part");
        let cancel = Arc::new(AtomicBool::new(false));
        let downloaded = Arc::new(AtomicU64::new(0));
        let mut file = File::create(&partial).expect("create part");
        let mut reader =
            reims_testkit::CancellingReader::new(b"engine-archive-bytes", Arc::clone(&cancel));
        let error = crate::http::copy_body(&mut reader, &mut file, &downloaded, 0, &cancel, |_| {})
            .expect_err("cancel must stop the copy");
        assert!(
            matches!(error, crate::error::AppError::Cancelled),
            "cancel must surface the typed variant, got {error:?}"
        );
        assert_eq!(error.to_string(), "cancelled by user");
        drop(file);
        assert_eq!(
            downloaded.load(Ordering::Relaxed),
            b"engine-archive-bytes".len() as u64
        );
        assert_eq!(
            std::fs::read(&partial).expect("read part"),
            b"engine-archive-bytes"
        );
    }

    #[test]
    fn changelog_parser_property() {
        let fragments = [
            "",
            "# Engine changelog",
            "Range: `a` → HEAD",
            "### Summary",
            "## ",
            "## x",
            "## a · b",
            "## · ",
            "##  ·  ",
            "body · line",
            "\u{1F600}",
            "###",
        ];
        for left in fragments {
            for right in fragments {
                let raw = format!("{left}\n{right}");
                let _ = parse_changelog(&raw);
                let _ = changelog_summary(&raw);
            }
        }
        for index in 0..64_u32 {
            let sha = format!("sha{index:02}");
            let raw = format!(
                "# Engine changelog\n\n## {sha} · 2026-11-{:02}T12:00:00Z\n\n### Subject {index}\n\nBody {index}.\n",
                index % 28 + 1
            );
            let entries = parse_changelog(&raw);
            assert_eq!(entries.len(), 1, "{raw}");
            assert_eq!(entries[0].sha, sha);
            assert_eq!(entries[0].subject, format!("Subject {index}"));
            assert_eq!(entries[0].body, format!("Body {index}."));
            assert!(entries[0].date.starts_with("2026-11-"));
        }
    }

    #[test]
    fn supports_macos_table() {
        let cases = [
            ("26", "26", true),
            ("26", "26.0", false),
            ("26.4.1", "26.4.1", true),
            ("26.4.1", "26.4", false),
            ("26.4+", "26.4", true),
            ("26.4+", "26.4.1", true),
            ("26.4+", "27.1", true),
            ("26.4+", "26.3", false),
            ("26.4+", "garbage", false),
            ("garbage+", "26.4", false),
            ("26.4-Beta", "26.4-beta", true),
            ("26.4-Beta", "26.4", false),
        ];
        for (range, version, expected) in cases {
            let mut release = engine("host-master-aaa", HostOs::current());
            release.supported_macos_range = String::from(range);
            assert_eq!(
                supports_macos(&release, version),
                expected,
                "range {range:?} version {version:?}"
            );
        }
    }
}
