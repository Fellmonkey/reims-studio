//! Reading and presenting the engine catalog shown in the launcher.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::error::{AppError, AppResult};
use crate::fsutil;
use crate::i18n::Translator;
use reims_core::prelude::{
    Channel, EngineIndex, EngineManifest, EngineRelease, HostArch, HostOs, Validate, load_json,
    parse_json, size,
};
use reims_engine_mgr::{DEFAULT_VM, engine_dir, unpack_verified_tar_zst, vm_dir};

/// Release download root; each channel publishes `engines-<channel>/index.json`
/// and ARM bundles a separate `engines-arm-<channel>/index.json`.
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
/// or switching channels never evicts another channel's catalog. ARM hosts
/// use `index-<channel>-aarch64.json` instead (see [`cache_path_for`]), so
/// one portable folder shared between an x64 and an ARM host never clobbers
/// the other's catalog.
pub(crate) fn cache_path(root: &Path, channel: Channel) -> PathBuf {
    cache_path_for(root, channel, HostArch::current())
}

/// [`cache_path`] for an explicit host architecture: the x86_64 name is the
/// existing on-disk contract and stays unchanged; aarch64 adds the suffix.
fn cache_path_for(root: &Path, channel: Channel, arch: HostArch) -> PathBuf {
    match arch {
        HostArch::X86_64 => root.join(format!("index-{channel}.json")),
        HostArch::Aarch64 => root.join(format!("index-{channel}-aarch64.json")),
    }
}

/// Loads one channel's cached catalog.
///
/// Falls back to the master channel's cache, then to the legacy single
/// `index.json` written by older builds (read on every architecture), so an
/// upgrade keeps working offline before the first per-channel refresh.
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
    // `engine.id` is attacker-reachable text: reject separators, hidden names
    // and Windows drive prefixes before joining it anywhere.
    let bundle = reims_engine_mgr::engine_dir_checked(root, &engine_id).ok()?;
    bundle.join("manifest.json").is_file().then_some(engine_id)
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
/// On aarch64 a missing ARM master index is not an error: no ARM engine has
/// been published yet, so the catalog is simply empty.
pub fn fetch(root: &Path, channel: Channel) -> AppResult<Vec<EngineRelease>> {
    fetch_index(root, channel, HostArch::current(), |url| {
        crate::http::get_with_retry(url, crate::constants::INDEX_TIMEOUT)
            .map_err(|error| error.to_string())
    })
}

/// [`fetch`] for an explicit host architecture and an injectable URL reader.
///
/// On aarch64 a 404 from the ARM master index is a legitimate "no ARM engine
/// published yet" state: the result is an empty catalog and nothing is
/// cached. x86_64 keeps the hard catalog error, and any other failure behaves
/// as before on both architectures.
fn fetch_index(
    root: &Path,
    channel: Channel,
    arch: HostArch,
    get: impl Fn(&str) -> Result<String, String>,
) -> AppResult<Vec<EngineRelease>> {
    let url = index_url(channel, arch);
    let (raw, actual_channel) = match get(&url) {
        Ok(raw) => (raw, channel),
        Err(error) => match master_fallback(channel, &error, arch) {
            Some(fallback) => match get(&fallback) {
                Ok(raw) => (raw, Channel::Master),
                Err(fallback_error) if missing_arm_master(arch, &fallback_error) => {
                    return Ok(Vec::new());
                }
                Err(fallback_error) => {
                    return Err(AppError::Task(format!(
                        "{channel} catalog unavailable ({error}); {fallback} also failed: {fallback_error}"
                    )));
                }
            },
            None if missing_arm_master(arch, &error) => return Ok(Vec::new()),
            None => return Err(AppError::Task(format!("{url}: {error}"))),
        },
    };
    let index = parse_index(&raw)?;
    // Cache under the channel actually fetched: a master fallback must not
    // overwrite (or masquerade as) the requested channel's cache file.
    cache(root, actual_channel, arch, raw.as_bytes())?;
    host_engines(index)
}

/// Whether `error` means the ARM master index does not exist: on aarch64
/// that is the expected state before the first ARM engine is published.
fn missing_arm_master(arch: HostArch, error: &str) -> bool {
    arch == HostArch::Aarch64 && error.contains("404")
}

/// Only `engines-master` is published today. A 404 from another channel means
/// its release was never created, not that the network is down; retry master.
/// On aarch64 that is the ARM master index, never the x86_64 one.
fn master_fallback(channel: Channel, error: &str, arch: HostArch) -> Option<String> {
    (channel != Channel::Master && error.contains("404")).then(|| index_url(Channel::Master, arch))
}

/// Rejects an implausibly large body before parsing the release index contract.
fn parse_index(raw: &str) -> AppResult<EngineIndex> {
    if raw.len() > MAX_INDEX_BYTES {
        return Err(AppError::Task(String::from("release index is too large")));
    }
    Ok(parse_json(raw, Path::new("release/index.json"))?)
}

/// Release index URL for `channel` on `arch`; x86_64 bundles live under
/// `engines-<channel>`, ARM bundles under the separate `engines-arm-<channel>`
/// tag (old launchers reject a shared index carrying the `arch` field).
fn index_url(channel: Channel, arch: HostArch) -> String {
    match arch {
        HostArch::X86_64 => format!("{INDEX_BASE}/engines-{channel}/index.json"),
        HostArch::Aarch64 => format!("{INDEX_BASE}/engines-arm-{channel}/index.json"),
    }
}

/// Writes the downloaded index to the portable folder atomically, under the
/// channel and architecture it was fetched from.
fn cache(root: &Path, channel: Channel, arch: HostArch, raw: &[u8]) -> AppResult<()> {
    std::fs::create_dir_all(root)?;
    fsutil::write_atomic(&cache_path_for(root, channel, arch), raw)?;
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
        |_| {
            // The archive is hashed while it is unpacked below
            // (`unpack_verified_tar_zst`), which installs nothing on a
            // mismatch; verifying here as well would read the whole file
            // twice and defeat the single-pass install.
            Ok(())
        },
    )?;
    let destination = engine_dir(root, &engine.engine_id);
    unpack_verified_tar_zst(&archive, &destination, &engine.archive_sha256)
        .map_err(|error| AppError::Task(error.to_string()))?;
    // The index is only a claim about the archive; the manifest unpacked
    // from it is what will actually run. Refuse (and remove the partial
    // install, so `engine_is_installed` cannot claim this bundle) when the
    // two disagree or the manifest itself is unusable here.
    verify_unpacked_install(&destination, engine, env!("CARGO_PKG_VERSION"))
}

/// Post-unpack gate for [`install_with_cancel`]: verify the unpacked bundle,
/// and on refusal remove the partial install so no later check mistakes it
/// for a usable engine.
///
/// The install lock is already released here, so a concurrent install of the
/// same engine id may commit a fresh tree between the unpack and this check.
/// Cleanup therefore removes the tree only while it still carries the
/// manifest this unpack produced (see [`manifest_identity`]): a replaced
/// tree belongs to the other install and must survive.
pub(crate) fn verify_unpacked_install(
    destination: &Path,
    engine: &EngineRelease,
    app_version: &str,
) -> AppResult<()> {
    let unpacked = manifest_identity(destination);
    if let Err(error) = verify_unpacked_manifest(destination, engine, app_version) {
        discard_rejected_unpack(destination, unpacked);
        return Err(error);
    }
    Ok(())
}

/// Identity of the manifest at `destination`, read incrementally so an
/// oversized or hostile manifest cannot balloon memory. `None` when the
/// manifest is missing or unreadable.
fn manifest_identity(destination: &Path) -> Option<[u8; 32]> {
    use sha2::{Digest as _, Sha256};
    use std::io::Read as _;

    let file = std::fs::File::open(destination.join("manifest.json")).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hasher.update(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    let digest = hasher.finalize();
    let mut identity = [0_u8; 32];
    identity.copy_from_slice(&digest);
    Some(identity)
}

/// Removes a refused unpack only while `destination` still carries the
/// manifest recorded for it, unless no manifest existed at snapshot time.
///
/// A concurrent install may have committed a good tree after the install
/// lock was released; deleting that tree would destroy a working engine, so
/// a changed or vanished manifest keeps it. When the recorded identity is
/// `None`, the manifest was missing from the start — nothing a concurrent
/// install could have replaced existed, so the tree is certainly the failed
/// unpack's own and is removed unconditionally.
fn discard_rejected_unpack(destination: &Path, recorded: Option<[u8; 32]>) {
    match recorded {
        None => {
            let _ = std::fs::remove_dir_all(destination);
        }
        Some(recorded) => {
            if manifest_identity(destination) == Some(recorded) {
                let _ = std::fs::remove_dir_all(destination);
            }
        }
    }
}

/// Why a catalog entry cannot be used by launcher `app_version`, spelled out
/// for the user; `None` when the entry is compatible.
pub(crate) fn release_incompatibility(engine: &EngineRelease, app_version: &str) -> Option<String> {
    let arch = engine.arch.unwrap_or_default();
    if arch != HostArch::current() {
        return Some(format!(
            "engine {} was built for {}/{} but this host is {}/{}",
            engine.engine_id,
            engine.os,
            arch,
            HostOs::current(),
            HostArch::current(),
        ));
    }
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
    let arch = manifest.arch.unwrap_or_default();
    if arch != HostArch::current() {
        return Some(format!(
            "engine {} was built for {}/{} but this host is {}/{}",
            manifest.engine_id,
            manifest.os,
            arch,
            HostOs::current(),
            HostArch::current(),
        ));
    }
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
    let os = HostOs::current();
    let arch = HostArch::current();
    let mut engines: Vec<EngineRelease> = index
        .engines
        .into_iter()
        .filter(|engine| engine.runs_on(os, arch))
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

#[cfg(test)]
mod tests;
