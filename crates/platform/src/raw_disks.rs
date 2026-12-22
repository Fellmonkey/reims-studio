//! Raw host-disk enumeration for device passthrough.
//!
//! The listing is fail-closed: the system disk, the disk holding the
//! portable folder, mounted volumes, multi-extent (storage-pool) disks
//! and GPT EFI/MSR/WinRE partitions never appear. What remains are
//! offline whole disks and unmounted partitions (APFS first, the classic
//! Boot Camp layout), each spelled as the device path the QEMU
//! `format=host_device` drive and the stored `raw_disk_path` name.
//!
//! Windows probes `Get-Disk`/`Get-Partition` through one PowerShell
//! process (the `host_facts` pattern); Linux reads `lsblk -J`. Both go
//! through the bounded runner, and any probe failure is an error, never
//! an empty listing wearing a success's clothes. The filter itself is
//! pure (`filter_candidates`) over the normalized probe rows, pinned
//! by unit tests over both probe shapes.
//!
//! On Linux the system disk is judged by the root mount's source device
//! (from `/proc/mounts`) as well as by the `/` mountpoint `lsblk`
//! reports, and every candidate device additionally passes a
//! write-access probe (an open for read/write that drops without
//! touching a byte) before it may list — QEMU needs write access, and
//! a device the account cannot open (wrong group, busy) must never be
//! offered. The probe is injected into the filter so the exclusion is
//! pinned by pure tests on every host. "Offline" on Linux means "no
//! mounted descendant", so a disk backing an active but unmounted
//! dm/LVM, dm-crypt or mdraid stack (or swap, including `/proc/swaps`
//! entries) is tracked separately as in use and never offered either.

use std::path::Path;
#[cfg(any(windows, target_os = "linux"))]
use std::time::Duration;

use thiserror::Error;

/// Failures of the raw-disk listing.
#[derive(Debug, Error)]
pub enum RawDisksError {
    /// No raw-disk probe exists for this host OS.
    #[error("raw disk listing is not supported on this host OS")]
    Unsupported,
    /// The probe tool did not answer or its output did not parse.
    #[error("raw disk probe failed: {0}")]
    Probe(String),
}

/// One host disk or disk partition a VM may boot from raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDiskCandidate {
    /// Device path (`\\.\PhysicalDrive2`, `\\.\Harddisk0Partition2`,
    /// `/dev/sdb`, `/dev/sdb2`).
    pub device_path: String,
    /// Physical disk number (Windows), when the probe reported one.
    pub disk_number: Option<u32>,
    /// Partition number within the disk, or `None` for a whole disk.
    pub partition_number: Option<u32>,
    /// Guest-visible size in bytes.
    pub size_bytes: u64,
    /// Disk friendly name / model, or the partition label.
    pub label: String,
    /// Whether the disk (or the named partition) holds an APFS volume.
    pub is_apfs: bool,
    /// Whether the disk is offline (Windows `IsOffline`; on Linux, no
    /// mounted descendant — the equivalent "not in use" state).
    pub offline: bool,
    /// Whether the disk is read-only (never offered: QEMU needs write).
    pub read_only: bool,
}

/// One probed physical disk, normalized across both host probes.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiskProbe {
    /// Whole-disk device path.
    pub(crate) whole_device: String,
    /// Physical disk number, when the host names one (Windows).
    pub(crate) disk_number: Option<u32>,
    /// Friendly name / model.
    pub(crate) label: String,
    /// Disk size in bytes.
    pub(crate) size_bytes: u64,
    /// Windows `IsOffline`; Linux: no mounted descendant.
    pub(crate) offline: bool,
    /// The disk or a descendant belongs to an active stack (dm/LVM,
    /// dm-crypt, mdraid) or is a swap device, so it is in use even when
    /// nothing under it is mounted.
    pub(crate) in_use: bool,
    /// Disk is read-only.
    pub(crate) read_only: bool,
    /// The probe could not attribute every extent of the disk to it.
    pub(crate) multi_extent: bool,
    /// A system/boot partition lives on this disk.
    pub(crate) system: bool,
    /// Every mounted path on the disk (drive letters, mountpoints).
    pub(crate) mount_paths: Vec<String>,
    /// The disk's partitions, in probe order.
    pub(crate) partitions: Vec<PartitionProbe>,
}

/// One probed partition, normalized across both host probes.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PartitionProbe {
    /// Partition device path.
    pub(crate) device: String,
    /// Partition number within its disk, when the host names one.
    pub(crate) number: Option<u32>,
    /// Partition label (may be empty).
    pub(crate) label: String,
    /// Partition size in bytes.
    pub(crate) size_bytes: u64,
    /// Type spelling used for the EFI/MSR/WinRE exclusion and APFS
    /// detection: a GPT type GUID and/or name on Windows, the partition
    /// type GUID plus label and filesystem on Linux.
    pub(crate) type_label: String,
    /// Whether the partition is mounted (has an access path/mountpoint).
    pub(crate) mounted: bool,
    /// The partition or a descendant belongs to an active stack
    /// (dm/LVM, dm-crypt, mdraid) or is a swap device.
    pub(crate) in_use: bool,
    /// System/boot partition.
    pub(crate) system: bool,
}

/// GPT partition type GUIDs that must never be offered: EFI system,
/// Microsoft reserved (MSR) and Windows Recovery (WinRE).
#[cfg(any(windows, target_os = "linux", test))]
const EXCLUDED_TYPE_MARKERS: [&str; 8] = [
    "{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}",
    "{e3c9e316-0b5c-4db8-817d-f92df00215ae}",
    "{de94bba4-06d6-4d40-a16a-bfd50179d6ab}",
    "microsoft reserved",
    "windows recovery",
    "microsoft recovery",
    "winre",
    "efi",
];

/// The GPT type GUID of an APFS container partition.
#[cfg(any(windows, target_os = "linux", test))]
const APFS_TYPE_MARKER: &str = "7c3457ef-0000-11aa-aa11-00306543ecac";

#[cfg(any(windows, target_os = "linux", test))]
fn type_is_excluded(type_label: &str) -> bool {
    let lower = type_label.to_ascii_lowercase();
    EXCLUDED_TYPE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

#[cfg(any(windows, target_os = "linux", test))]
fn type_is_apfs(type_label: &str) -> bool {
    let lower = type_label.to_ascii_lowercase();
    lower.contains("apfs") || lower.contains(APFS_TYPE_MARKER)
}

/// Whether `mount_paths` holds the portable root: a mountpoint equal to
/// the root or an ancestor of it (drive letter on Windows, mountpoint on
/// Linux). Both sides are normalized (separators, trailing slash, case)
/// because the probes spell paths their own way.
#[cfg(any(windows, target_os = "linux", test))]
fn holds_portable_root(mount_paths: &[String], portable_root: &Path) -> bool {
    // A filesystem root keeps its "/" instead of trimming to "": the
    // empty string would match nothing and skip the root mount.
    let normalize = |path: &str| {
        let path = path.replace('\\', "/");
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() && path.starts_with('/') {
            String::from("/")
        } else {
            trimmed.to_ascii_lowercase()
        }
    };
    let root = normalize(&portable_root.to_string_lossy());
    if root.is_empty() {
        return false;
    }
    mount_paths.iter().any(|mount| {
        let mount = normalize(mount);
        if mount.is_empty() {
            return false;
        }
        root == mount
            // The root mount "/" contains every absolute path; stripping
            // it would swallow the separator and fail the boundary check.
            || (mount == "/" && root.starts_with('/'))
            || root
                .strip_prefix(&mount)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// The fail-closed candidate filter over normalized probe rows, with
/// no per-device access probe (the Windows path: its `IsOffline`/
/// `IsReadOnly` probe answers stay authoritative). Compiled for the
/// Windows listing path and everywhere for the pure tests.
#[cfg(any(windows, test))]
#[must_use]
pub(crate) fn filter_candidates(
    disks: &[DiskProbe],
    portable_root: &Path,
) -> Vec<RawDiskCandidate> {
    filter_candidates_with_probe(disks, portable_root, &|_| true)
}

/// The fail-closed candidate filter over normalized probe rows.
///
/// Excluded whole-disk: system disks, multi-extent disks, read-only
/// disks, and any disk holding the portable root. Offered: a whole
/// offline disk whose partitions are all unmounted, and every unmounted
/// non-system partition that is not an EFI/MSR/WinRE partition. APFS
/// candidates sort first; ties break whole-disk before partitions, then
/// by disk and partition number.
///
/// `writable(device_path)` is the injected write-access probe: a
/// candidate whose device it rejects (the account cannot open it
/// read/write — wrong group, busy device) never lists, on top of every
/// exclusion above. The Linux listing passes the real device probe;
/// tests pass closures. Compiled where a listing exists (Windows,
/// Linux) and everywhere for the pure tests.
#[cfg(any(windows, target_os = "linux", test))]
#[must_use]
pub(crate) fn filter_candidates_with_probe(
    disks: &[DiskProbe],
    portable_root: &Path,
    writable: &dyn Fn(&str) -> bool,
) -> Vec<RawDiskCandidate> {
    let mut candidates: Vec<RawDiskCandidate> = Vec::new();
    for disk in disks {
        if disk.system
            || disk.multi_extent
            || disk.read_only
            || holds_portable_root(&disk.mount_paths, portable_root)
        {
            continue;
        }
        let disk_is_apfs = disk
            .partitions
            .iter()
            .any(|part| type_is_apfs(&part.type_label));
        let all_unmounted = disk.partitions.iter().all(|part| !part.mounted);
        if disk.offline && all_unmounted && !disk.in_use && writable(&disk.whole_device) {
            candidates.push(RawDiskCandidate {
                device_path: disk.whole_device.clone(),
                disk_number: disk.disk_number,
                partition_number: None,
                size_bytes: disk.size_bytes,
                label: disk.label.clone(),
                is_apfs: disk_is_apfs,
                offline: disk.offline,
                read_only: disk.read_only,
            });
        }
        for partition in &disk.partitions {
            if partition.mounted
                || partition.in_use
                || partition.system
                || partition.size_bytes == 0
                || type_is_excluded(&partition.type_label)
                || !writable(&partition.device)
            {
                continue;
            }
            candidates.push(RawDiskCandidate {
                device_path: partition.device.clone(),
                disk_number: disk.disk_number,
                partition_number: partition.number,
                size_bytes: partition.size_bytes,
                label: if partition.label.is_empty() {
                    disk.label.clone()
                } else {
                    partition.label.clone()
                },
                is_apfs: type_is_apfs(&partition.type_label),
                offline: disk.offline,
                read_only: disk.read_only,
            });
        }
    }
    // APFS partitions first (the Boot Camp layout), then APFS whole
    // disks, then plain whole disks, then plain partitions.
    let rank = |candidate: &RawDiskCandidate| match (candidate.is_apfs, candidate.partition_number)
    {
        (true, Some(_)) => 0,
        (true, None) => 1,
        (false, None) => 2,
        (false, Some(_)) => 3,
    };
    candidates.sort_by(|left, right| {
        rank(left)
            .cmp(&rank(right))
            .then_with(|| left.disk_number.cmp(&right.disk_number))
            .then_with(|| left.partition_number.cmp(&right.partition_number))
            .then_with(|| left.device_path.cmp(&right.device_path))
    });
    candidates
}

/// Lists the raw disks this host may pass through to a VM, fail-closed
/// (see the module docs). `portable_root` names the folder the listing
/// must never offer a disk from.
///
/// # Errors
///
/// Returns [`RawDisksError::Unsupported`] where no probe exists, and
/// [`RawDisksError::Probe`] when the probe tool fails or its output
/// cannot be parsed — an unreadable host never yields an empty listing.
pub fn list_raw_disks(portable_root: &Path) -> Result<Vec<RawDiskCandidate>, RawDisksError> {
    #[cfg(windows)]
    {
        let output = crate::proc::run_bounded_output(
            "powershell.exe",
            &["-NoProfile", "-Command", WINDOWS_DISKS_SCRIPT],
            Duration::from_secs(25),
        )
        .ok_or_else(|| RawDisksError::Probe(String::from("powershell did not answer")))?;
        if !output.status.success() {
            return Err(RawDisksError::Probe(format!(
                "powershell exited {}",
                output.status
            )));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let disks = parse_windows_disks(&text)
            .map_err(|error| RawDisksError::Probe(format!("parsing Get-Disk output: {error}")))?;
        Ok(filter_candidates(&disks, portable_root))
    }
    #[cfg(target_os = "linux")]
    {
        let output = crate::proc::run_bounded_output(
            "lsblk",
            &[
                "-J",
                "-b",
                "-o",
                "NAME,TYPE,SIZE,FSTYPE,MOUNTPOINTS,RO,PARTTYPE,PARTLABEL,PARTN,MODEL",
            ],
            Duration::from_secs(10),
        )
        .ok_or_else(|| RawDisksError::Probe(String::from("lsblk did not answer")))?;
        if !output.status.success() {
            return Err(RawDisksError::Probe(format!(
                "lsblk exited {}",
                output.status
            )));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let disks = parse_lsblk(&text, root_mount_source().as_deref(), &in_use_devices())
            .map_err(|error| RawDisksError::Probe(format!("parsing lsblk output: {error}")))?;
        Ok(filter_candidates_with_probe(
            &disks,
            portable_root,
            &device_writable,
        ))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = portable_root;
        Err(RawDisksError::Unsupported)
    }
}

/// One PowerShell process reads every disk and partition as JSON
/// (the `host_facts` probe shape, but structured: sizes are uint64 and
/// access paths decide mounted-ness). Compiled on every host (the
/// Windows probe is its only production user) so the script text is
/// pinned by tests in the Linux CI too.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows probe runs it in production; compiled everywhere so tests pin it"
    )
)]
const WINDOWS_DISKS_SCRIPT: &str = "$ErrorActionPreference='SilentlyContinue'; \
$disks=@(Get-Disk | ForEach-Object { $d=$_; \
$parts=@(Get-Partition -DiskNumber $d.Number | ForEach-Object { $p=$_; \
[pscustomobject]@{Number=$p.PartitionNumber; Size=[uint64]$p.Size; \
Type=[string]$p.Type; Guid=[string]$p.Guid; IsSystem=[bool]$p.IsSystem; \
IsBoot=[bool]$p.IsBoot; AccessPaths=@($p.AccessPaths)} }); \
[pscustomobject]@{Number=$d.Number; FriendlyName=[string]$d.FriendlyName; \
Size=[uint64]$d.Size; IsOffline=[bool]$d.IsOffline; IsReadOnly=[bool]$d.IsReadOnly; \
NumberOfPartitions=[int]$d.NumberOfPartitions; Parts=$parts} }); \
ConvertTo-Json -InputObject $disks -Depth 4 -Compress";

#[cfg(any(windows, target_os = "linux", test))]
fn json_u64(value: Option<&serde_json::Value>) -> u64 {
    match value {
        Some(serde_json::Value::Number(number)) => number.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(any(windows, target_os = "linux", test))]
fn json_u32(value: Option<&serde_json::Value>) -> Option<u32> {
    match value {
        Some(serde_json::Value::Number(number)) => {
            number.as_u64().and_then(|n| u32::try_from(n).ok())
        }
        Some(serde_json::Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(any(windows, target_os = "linux", test))]
fn json_bool(value: Option<&serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::String(text)) => {
            matches!(text.trim(), "true" | "True" | "1")
        }
        Some(serde_json::Value::Number(number)) => number.as_i64().is_some_and(|n| n != 0),
        _ => false,
    }
}

#[cfg(any(windows, target_os = "linux", test))]
fn json_str(value: Option<&serde_json::Value>) -> String {
    value
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Normalizes a `ConvertTo-Json` payload to a row list: PowerShell may
/// collapse a one-row array to a bare object.
#[cfg(any(windows, test))]
fn json_rows(value: &serde_json::Value) -> Vec<serde_json::Value> {
    match value {
        serde_json::Value::Array(rows) => rows.clone(),
        serde_json::Value::Object(_) => vec![value.clone()],
        _ => Vec::new(),
    }
}

/// Parses the Windows probe's JSON into normalized disk rows.
///
/// # Errors
///
/// Returns a message when the text is not JSON at all.
#[cfg(any(windows, test))]
pub(crate) fn parse_windows_disks(text: &str) -> Result<Vec<DiskProbe>, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let mut disks = Vec::new();
    for row in json_rows(&value) {
        let Some(number) = json_u32(row.get("Number")) else {
            continue;
        };
        let label = json_str(row.get("FriendlyName"));
        let parts = json_rows(&row.get("Parts").cloned().unwrap_or(serde_json::Value::Null));
        let reported = json_u64(row.get("NumberOfPartitions"));
        let multi_extent = label.to_ascii_lowercase().contains("storage space")
            || (reported > 0 && reported != parts.len() as u64);
        let mut partitions = Vec::new();
        let mut mount_paths = Vec::new();
        let mut system = false;
        for part in &parts {
            let part_number = json_u32(part.get("Number"));
            let is_system = json_bool(part.get("IsSystem")) || json_bool(part.get("IsBoot"));
            system |= is_system;
            let access: Vec<String> = part
                .get("AccessPaths")
                .and_then(serde_json::Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|path| !path.is_empty())
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            mount_paths.extend(access.iter().cloned());
            let type_label = format!(
                "{} {} {}",
                json_str(part.get("Type")),
                json_str(part.get("Guid")),
                json_str(part.get("Guid"))
            );
            let device = part_number.map_or_else(
                || format!(r"\\.\PhysicalDrive{number}"),
                |partition| format!(r"\\.\Harddisk{number}Partition{partition}"),
            );
            partitions.push(PartitionProbe {
                device,
                number: part_number,
                label: String::new(),
                size_bytes: json_u64(part.get("Size")),
                type_label,
                mounted: !access.is_empty(),
                // The Windows probe's IsOffline/IsReadOnly answers are the
                // in-use signal there; no stack walk is needed.
                in_use: false,
                system: is_system,
            });
        }
        disks.push(DiskProbe {
            whole_device: format!(r"\\.\PhysicalDrive{number}"),
            disk_number: Some(number),
            label,
            size_bytes: json_u64(row.get("Size")),
            offline: json_bool(row.get("IsOffline")),
            in_use: false,
            read_only: json_bool(row.get("IsReadOnly")),
            multi_extent,
            system,
            mount_paths,
            partitions,
        });
    }
    Ok(disks)
}

#[cfg(any(target_os = "linux", test))]
fn lsblk_mountpoints(row: &serde_json::Value) -> Vec<String> {
    let collect = |value: Option<&serde_json::Value>| -> Vec<String> {
        match value {
            Some(serde_json::Value::Array(rows)) => rows
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(ToOwned::to_owned)
                .collect(),
            Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                vec![text.trim().to_owned()]
            }
            _ => Vec::new(),
        }
    };
    let mut mounts = collect(row.get("mountpoints"));
    mounts.extend(collect(row.get("mountpoint")));
    mounts
}

#[cfg(any(target_os = "linux", test))]
fn lsblk_children(row: &serde_json::Value) -> Vec<serde_json::Value> {
    row.get("children")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// One `lsblk` row (disk or descendant) flattened for the filter: its
/// own mountpoints plus every descendant mountpoint.
#[cfg(any(target_os = "linux", test))]
fn lsblk_collect_mounts(row: &serde_json::Value) -> Vec<String> {
    let mut mount_paths = lsblk_mountpoints(row);
    for child in lsblk_children(row) {
        mount_paths.extend(lsblk_collect_mounts(&child));
    }
    mount_paths
}

/// Whether an `lsblk` row is itself an active holder or swap device:
/// device-mapper/LVM, dm-crypt, mdraid (any `raid*` type) or a swap
/// filesystem. Such a stack is in use even when nothing under it is
/// mounted, so it must never be handed to QEMU as a raw disk.
#[cfg(any(target_os = "linux", test))]
fn lsblk_row_in_use(row: &serde_json::Value) -> bool {
    let kind = json_str(row.get("type")).to_ascii_lowercase();
    let fstype = json_str(row.get("fstype")).to_ascii_lowercase();
    kind == "lvm" || kind == "crypt" || kind.starts_with("raid") || fstype == "swap"
}

/// Whether `row` or any descendant is an active stack, or a device listed
/// in `/proc/swaps`. `lsblk` nests a holder under the device it holds, so
/// an unmounted disk backing an LVM/crypt/mdraid stack or swap shows up
/// here even though its mountpoint list is empty.
#[cfg(any(target_os = "linux", test))]
fn lsblk_subtree_in_use(row: &serde_json::Value, in_use_devices: &[String]) -> bool {
    let name = json_str(row.get("name"));
    let is_in_use_device = in_use_devices
        .iter()
        .any(|device| device == &format!("/dev/{name}"));
    is_in_use_device
        || lsblk_row_in_use(row)
        || lsblk_children(row)
            .iter()
            .any(|child| lsblk_subtree_in_use(child, in_use_devices))
}

/// The source device of the `/` mount in a `/proc/mounts` table,
/// delegating to [`crate::mounts::root_source`], which owns the
/// table's parsing next to the filesystem-kind reader.
#[cfg(any(target_os = "linux", test))]
fn root_source_from_mounts(text: &str) -> Option<String> {
    crate::mounts::root_source(text)
}

/// Reads the live `/proc/mounts` root source; `None` when the table
/// cannot be read (the `lsblk` mountpoints then judge alone).
#[cfg(target_os = "linux")]
fn root_mount_source() -> Option<String> {
    let text = std::fs::read_to_string("/proc/mounts").ok()?;
    root_source_from_mounts(&text)
}

/// Names of the devices/files in a `/proc/swaps` table (the header line
/// is skipped): active swap is in use even when `lsblk` cannot show a
/// `swap` filesystem on the backing device.
#[cfg(any(target_os = "linux", test))]
fn swap_devices_from_swaps(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .map(ToOwned::to_owned)
        .collect()
}

/// The live `/proc/swaps` device names; empty when the table cannot be
/// read (the `lsblk` fstype then judges alone).
#[cfg(target_os = "linux")]
fn swap_devices() -> Vec<String> {
    std::fs::read_to_string("/proc/swaps")
        .map(|text| swap_devices_from_swaps(&text))
        .unwrap_or_default()
}

/// Devices that are in use without being mounted: active swap from
/// `/proc/swaps`, plus every device held by another block device (a
/// non-empty `/sys/class/block/<name>/holders` means a dm/LVM, dm-crypt,
/// mdraid or other stack sits on it). `lsblk` normally nests the holder as
/// a child, but the sysfs signal covers stacks the JSON tree does not show.
#[cfg(target_os = "linux")]
fn in_use_devices() -> Vec<String> {
    let mut devices = swap_devices();
    let Ok(entries) = std::fs::read_dir("/sys/class/block") else {
        return devices;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Ok(mut holders) = std::fs::read_dir(entry.path().join("holders")) else {
            continue;
        };
        if holders.next().is_some() {
            devices.push(format!("/dev/{}", name.to_string_lossy()));
        }
    }
    devices
}

/// Whether the block-device `name` is `disk_name` itself or one of its
/// partitions: digits suffix (`sda2`, `mmcblk0p2`'s family aside) for
/// the classic naming, `p`+digits for the digit-terminated families
/// (`nvme0n1p2`, `mmcblk0p2`) — so `nvme0n11` (another namespace) never
/// reads as a partition of `nvme0n1`.
#[cfg(any(target_os = "linux", test))]
fn device_name_belongs_to_disk(name: &str, disk_name: &str) -> bool {
    let Some(rest) = name.strip_prefix(disk_name) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let digits_only = |text: &str| !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit());
    if disk_name.starts_with("nvme") || disk_name.contains("blk") {
        rest.strip_prefix('p').is_some_and(digits_only)
    } else {
        digits_only(rest)
    }
}

/// Whether the account may open `device_path` read/write. Opening a
/// block device read/write and dropping the handle changes nothing on
/// the device (no byte is written); it answers exactly the question
/// QEMU's own open will ask — group/ACL permission and busy-ness
/// included — so a `false` here means the candidate must not list.
#[cfg(target_os = "linux")]
fn device_writable(device_path: &str) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(device_path)
        .is_ok()
}

#[cfg(any(target_os = "linux", test))]
fn lsblk_partition(
    row: &serde_json::Value,
    mounted: bool,
    system: bool,
    in_use: bool,
) -> PartitionProbe {
    let name = json_str(row.get("name"));
    let type_label = format!(
        "{} {} {}",
        json_str(row.get("parttype")),
        json_str(row.get("partlabel")),
        json_str(row.get("fstype"))
    );
    PartitionProbe {
        device: format!("/dev/{name}"),
        number: json_u32(row.get("partn")),
        label: json_str(row.get("partlabel")),
        size_bytes: json_u64(row.get("size")),
        type_label,
        mounted,
        in_use,
        system,
    }
}

/// Parses `lsblk -J -b` output into normalized disk rows. Device-mapper
/// and loop devices never appear (they are not physical disks to pass
/// through). A disk is `offline` when nothing under it is mounted — the
/// Linux equivalent of Windows' offline state.
///
/// A disk is `system` when anything under it is mounted at `/` (the
/// `lsblk` mountpoints, which also catch the mapper/LUKS-on-disk case
/// through descendant mountpoints) or when `root_source` — the `/`
/// mount's source device from `/proc/mounts` — names the disk or one
/// of its partitions. Every partition of a system disk then carries
/// `system: true` (it belongs to the system disk), mirroring the
/// Windows probe's per-partition flag closely enough for the filter,
/// which excludes the disk wholesale on either signal.
///
/// # Errors
///
/// Returns a message when the text is not JSON or holds no device list.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_lsblk(
    text: &str,
    root_source: Option<&str>,
    in_use_devices: &[String],
) -> Result<Vec<DiskProbe>, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let rows = value
        .get("blockdevices")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| String::from("no blockdevices list"))?;
    let mut disks = Vec::new();
    for row in rows {
        if json_str(row.get("type")) != "disk" {
            continue;
        }
        let name = json_str(row.get("name"));
        if name.is_empty() || name.starts_with("dm-") || name.starts_with("loop") {
            continue;
        }
        let mount_paths = lsblk_collect_mounts(row);
        let root_name = root_source.and_then(|source| source.strip_prefix("/dev/"));
        let system = mount_paths.iter().any(|mount| mount == "/")
            || root_name.is_some_and(|found| device_name_belongs_to_disk(found, &name));
        let mut partitions = Vec::new();
        fn walk_children(
            row: &serde_json::Value,
            out: &mut Vec<PartitionProbe>,
            system: bool,
            in_use_devices: &[String],
        ) {
            for child in lsblk_children(row) {
                if json_str(child.get("type")) == "part" {
                    let mounted = !lsblk_mountpoints(&child).is_empty();
                    let in_use = lsblk_subtree_in_use(&child, in_use_devices);
                    out.push(lsblk_partition(&child, mounted, system, in_use));
                }
                walk_children(&child, out, system, in_use_devices);
            }
        }
        walk_children(row, &mut partitions, system, in_use_devices);
        let model = json_str(row.get("model"));
        disks.push(DiskProbe {
            whole_device: format!("/dev/{name}"),
            disk_number: None,
            label: if model.is_empty() {
                name.clone()
            } else {
                model
            },
            size_bytes: json_u64(row.get("size")),
            offline: mount_paths.is_empty(),
            in_use: lsblk_subtree_in_use(row, in_use_devices),
            read_only: json_bool(row.get("ro")),
            // One `lsblk` row per physical disk, and storage-pool
            // devices are device-mapper rows (already dropped above):
            // several partitions of one disk are not multi-extent
            // storage, so nothing here can truthfully set this.
            multi_extent: false,
            system,
            mount_paths,
            partitions,
        });
    }
    Ok(disks)
}

#[cfg(test)]
mod tests;
