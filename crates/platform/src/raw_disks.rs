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
//! pure ([`filter_candidates`]) over the normalized probe rows, pinned
//! by unit tests over both probe shapes.
//!
//! On Linux the system disk is judged by the root mount's source device
//! (from `/proc/mounts`) as well as by the `/` mountpoint `lsblk`
//! reports, and every candidate device additionally passes a
//! write-access probe (an open for read/write that drops without
//! touching a byte) before it may list — QEMU needs write access, and
//! a device the account cannot open (wrong group, busy) must never be
//! offered. The probe is injected into the filter so the exclusion is
//! pinned by pure tests on every host.

use std::path::Path;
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
    /// System/boot partition.
    pub(crate) system: bool,
}

/// GPT partition type GUIDs that must never be offered: EFI system,
/// Microsoft reserved (MSR) and Windows Recovery (WinRE).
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
const APFS_TYPE_MARKER: &str = "7c3457ef-0000-11aa-aa11-00306543ecac";

fn type_is_excluded(type_label: &str) -> bool {
    let lower = type_label.to_ascii_lowercase();
    EXCLUDED_TYPE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

fn type_is_apfs(type_label: &str) -> bool {
    let lower = type_label.to_ascii_lowercase();
    lower.contains("apfs") || lower.contains(APFS_TYPE_MARKER)
}

/// Whether `mount_paths` holds the portable root: a mountpoint equal to
/// the root or an ancestor of it (drive letter on Windows, mountpoint on
/// Linux). Both sides are normalized (separators, trailing slash, case)
/// because the probes spell paths their own way.
fn holds_portable_root(mount_paths: &[String], portable_root: &Path) -> bool {
    let normalize = |path: &str| {
        path.replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    let root = normalize(&portable_root.to_string_lossy());
    if root.is_empty() {
        return false;
    }
    mount_paths.iter().any(|mount| {
        let mount = normalize(mount);
        !mount.is_empty()
            && (root == mount
                || root
                    .strip_prefix(&mount)
                    .is_some_and(|rest| rest.starts_with('/')))
    })
}

/// The fail-closed candidate filter over normalized probe rows, with
/// no per-device access probe (the Windows path: its `IsOffline`/
/// `IsReadOnly` probe answers stay authoritative).
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "called by the Windows listing path; the pure filter is pinned by tests on every host"
    )
)]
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
/// tests pass closures.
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
        if disk.offline && all_unmounted && writable(&disk.whole_device) {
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
        let disks = parse_lsblk(&text, root_mount_source().as_deref())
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
/// access paths decide mounted-ness).
#[cfg(windows)]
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

fn json_u64(value: Option<&serde_json::Value>) -> u64 {
    match value {
        Some(serde_json::Value::Number(number)) => number.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn json_u32(value: Option<&serde_json::Value>) -> Option<u32> {
    match value {
        Some(serde_json::Value::Number(number)) => {
            number.as_u64().and_then(|n| u32::try_from(n).ok())
        }
        Some(serde_json::Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
}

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
                system: is_system,
            });
        }
        disks.push(DiskProbe {
            whole_device: format!(r"\\.\PhysicalDrive{number}"),
            disk_number: Some(number),
            label,
            size_bytes: json_u64(row.get("Size")),
            offline: json_bool(row.get("IsOffline")),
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
fn lsblk_partition(row: &serde_json::Value, mounted: bool, system: bool) -> PartitionProbe {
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
pub(crate) fn parse_lsblk(text: &str, root_source: Option<&str>) -> Result<Vec<DiskProbe>, String> {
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
        fn walk_children(row: &serde_json::Value, out: &mut Vec<PartitionProbe>, system: bool) {
            for child in lsblk_children(row) {
                if json_str(child.get("type")) == "part" {
                    let mounted = !lsblk_mountpoints(&child).is_empty();
                    out.push(lsblk_partition(&child, mounted, system));
                }
                walk_children(&child, out, system);
            }
        }
        walk_children(row, &mut partitions, system);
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
mod tests {
    use super::*;
    use std::path::Path;

    fn disk(number: u32, label: &str) -> DiskProbe {
        DiskProbe {
            whole_device: format!(r"\\.\PhysicalDrive{number}"),
            disk_number: Some(number),
            label: label.to_owned(),
            size_bytes: 1 << 40,
            offline: true,
            read_only: false,
            multi_extent: false,
            system: false,
            mount_paths: Vec::new(),
            partitions: Vec::new(),
        }
    }

    fn part(disk_number: u32, number: u32, type_label: &str, mounted: bool) -> PartitionProbe {
        PartitionProbe {
            device: format!(r"\\.\Harddisk{disk_number}Partition{number}"),
            number: Some(number),
            label: String::new(),
            size_bytes: 1 << 38,
            type_label: type_label.to_owned(),
            mounted,
            system: false,
        }
    }

    const ROOT: &str = r"C:\ReimsStudio";

    #[test]
    fn system_portable_mounted_multi_extent_and_read_only_disks_are_excluded() {
        // The OS disk (system partition + C: mounted) never appears.
        let mut system = disk(0, "System SSD");
        system.system = true;
        system.offline = false;
        system.mount_paths = vec![String::from("C:")];
        system.partitions = vec![part(0, 1, "MS BASIC", true)];

        // The disk holding the portable folder never appears, even when
        // the probe did not flag it as the system disk.
        let mut portable = disk(1, "Data SSD");
        portable.offline = false;
        portable.mount_paths = vec![String::from("D:")];

        // A mounted partition disqualifies mount-based listing of that
        // partition but the disk's other unmounted partition still lists.
        let mut shared = disk(2, "Shared");
        shared.offline = false;
        shared.partitions = vec![
            part(2, 1, "{7c3457ef-0000-11aa-aa11-00306543ecac}", true),
            part(2, 2, "MS BASIC", false),
        ];

        let mut multi = disk(3, "Pool");
        multi.multi_extent = true;

        let mut read_only = disk(4, "Locked");
        read_only.read_only = true;

        let candidates = filter_candidates(
            &[system, portable, multi, read_only, shared],
            Path::new(r"D:\ReimsStudio"),
        );
        assert_eq!(
            candidates
                .iter()
                .map(|c| c.device_path.as_str())
                .collect::<Vec<_>>(),
            [r"\\.\Harddisk2Partition2"],
            "only the unmounted partition of the shared disk remains: {candidates:?}"
        );
    }

    #[test]
    fn efi_msr_and_winre_partitions_are_excluded_and_apfs_sorts_first() {
        let mut bootcamp = disk(1, "Boot Camp SSD");
        bootcamp.partitions = vec![
            part(1, 1, "{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}", false),
            part(1, 2, "{e3c9e316-0b5c-4db8-817d-f92df00215ae}", false),
            part(1, 3, "{de94bba4-06d6-4d40-a16a-bfd50179d6ab}", false),
            part(1, 4, "{7c3457ef-0000-11aa-aa11-00306543ecac} APFS", false),
        ];
        // A plain offline disk with no APFS: listed after the APFS one.
        let plain = disk(2, "Plain SSD");

        let candidates = filter_candidates(&[plain, bootcamp], Path::new(ROOT));
        let devices: Vec<&str> = candidates.iter().map(|c| c.device_path.as_str()).collect();
        assert_eq!(
            devices,
            [
                r"\\.\Harddisk1Partition4",
                r"\\.\PhysicalDrive1",
                r"\\.\PhysicalDrive2",
            ],
            "{candidates:?}"
        );
        assert!(candidates[0].is_apfs);
        assert_eq!(candidates[0].partition_number, Some(4));
        assert_eq!(candidates[1].partition_number, None);
    }

    #[test]
    fn an_online_disk_with_a_mounted_partition_offers_no_whole_disk() {
        let mut online = disk(1, "Online");
        online.offline = false;
        online.partitions = vec![part(1, 1, "MS BASIC", true)];
        assert!(filter_candidates(&[online], Path::new(ROOT)).is_empty());
    }

    #[test]
    fn windows_probe_json_parses_into_candidates() {
        let text = r#"[{"Number":0,"FriendlyName":"OS Disk","Size":512110190592,
            "IsOffline":false,"IsReadOnly":false,"NumberOfPartitions":2,
            "Parts":[
              {"Number":1,"Size":104857600,"Type":"System","Guid":"{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}","IsSystem":true,"IsBoot":true,"AccessPaths":[]},
              {"Number":2,"Size":511772694528,"Type":"Basic","Guid":"{9f6d8a10-1111-2222-3333-444444444444}","IsSystem":false,"IsBoot":false,"AccessPaths":["C:\\"]}]},
            {"Number":2,"FriendlyName":"Boot Camp","Size":256060514304,
            "IsOffline":true,"IsReadOnly":false,"NumberOfPartitions":1,
            "Parts":[
              {"Number":1,"Size":255654838272,"Type":"Unknown","Guid":"{7c3457ef-0000-11aa-aa11-00306543ecac}","IsSystem":false,"IsBoot":false,"AccessPaths":[]}]}]"#;
        let disks = parse_windows_disks(text).expect("parse windows probe");
        assert_eq!(disks.len(), 2);
        assert!(disks[0].system, "the OS disk carries the system partition");
        assert!(disks[0].partitions[1].mounted);

        let candidates = filter_candidates(&disks, Path::new(ROOT));
        assert_eq!(candidates.len(), 2, "{candidates:?}");
        assert!(candidates[0].is_apfs, "APFS partitions sort first");
        assert_eq!(candidates[0].device_path, r"\\.\Harddisk2Partition1");
        assert_eq!(candidates[1].device_path, r"\\.\PhysicalDrive2");

        // A bare object (PowerShell collapsing a one-disk array) parses too.
        let single = r#"{"Number":3,"FriendlyName":"Solo","Size":1000,"IsOffline":true,
            "IsReadOnly":false,"NumberOfPartitions":0,"Parts":[]}"#;
        let disks = parse_windows_disks(single).expect("parse single");
        assert_eq!(disks.len(), 1);
        assert!(parse_windows_disks("not json").is_err());
    }

    #[test]
    fn lsblk_json_parses_and_filters() {
        let text = r#"{"blockdevices":[
            {"name":"sda","type":"disk","size":"512110190592","fstype":null,
             "mountpoints":[null],"ro":"0","model":"OS SSD",
             "children":[
               {"name":"sda1","type":"part","size":"511772694528","fstype":"ntfs",
                "mountpoints":["/mnt/data"],"ro":"0","parttype":"{0fc63daf-8483-4772-8e79-3d69d8477de4}",
                "partlabel":"Basic data","partn":1}]},
            {"name":"sdb","type":"disk","size":"256060514304","fstype":null,
             "mountpoints":[null],"ro":"0","model":"Camp",
             "children":[
               {"name":"sdb1","type":"part","size":"255654838272","fstype":"apfs",
                "mountpoints":[null],"ro":"0","parttype":"{7c3457ef-0000-11aa-aa11-00306543ecac}",
                "partlabel":"APFS","partn":1}]},
            {"name":"dm-0","type":"disk","size":"1000","fstype":null,"mountpoints":[null],"ro":"0"}
            ]}"#;
        let disks = parse_lsblk(text, None).expect("parse lsblk");
        assert_eq!(
            disks.len(),
            2,
            "the device-mapper disk is dropped: {disks:?}"
        );
        assert!(!disks[0].offline, "sda has a mounted partition");
        assert!(disks[1].offline, "sdb has nothing mounted");

        let candidates = filter_candidates(&disks, Path::new("/home/user/reims"));
        let devices: Vec<&str> = candidates.iter().map(|c| c.device_path.as_str()).collect();
        assert_eq!(devices, ["/dev/sdb1", "/dev/sdb"], "{candidates:?}");
        assert!(candidates[0].is_apfs);
        assert_eq!(candidates[0].partition_number, Some(1));
        assert_eq!(candidates[0].label, "APFS");

        // A disk mounted at / is the system disk and never lists.
        let text = r#"{"blockdevices":[{"name":"sda","type":"disk","size":"1000",
            "mountpoints":[null],"ro":"0","children":[
              {"name":"sda1","type":"part","size":"900","fstype":"ext4",
               "mountpoints":["/"],"ro":"0","partn":1}]}]}"#;
        let disks = parse_lsblk(text, None).expect("parse root disk");
        assert!(disks[0].system);
        assert!(
            disks[0].partitions[0].system,
            "a partition of the system disk is a system partition"
        );
        assert!(filter_candidates(&disks, Path::new("/home/user/reims")).is_empty());
        assert!(parse_lsblk("{}", None).is_err());
        assert!(parse_lsblk("not json", None).is_err());
    }

    #[test]
    fn root_source_marks_the_system_disk_and_its_partitions() {
        // Nothing is mounted at / in the lsblk output (the root mount
        // need not surface there — LUKS/mapper stacks, overmounts);
        // the /proc/mounts root source still names the system disk.
        let text = r#"{"blockdevices":[
            {"name":"sda","type":"disk","size":"512110190592","mountpoints":[null],
             "ro":"0","model":"OS SSD","children":[
               {"name":"sda1","type":"part","size":"104857600","fstype":"vfat",
                "mountpoints":[null],"ro":"0","partn":1},
               {"name":"sda2","type":"part","size":"511000000000","fstype":"ext4",
                "mountpoints":[null],"ro":"0","partn":2}]},
            {"name":"nvme0n1","type":"disk","size":"256060514304","mountpoints":[null],
             "ro":"0","model":"Spare NVMe","children":[
               {"name":"nvme0n1p1","type":"part","size":"255000000000","fstype":"ext4",
                "mountpoints":[null],"ro":"0","partn":1}]},
            {"name":"sdb","type":"disk","size":"1000","mountpoints":[null],"ro":"0",
             "model":"Old disk"}]}"#;
        let disks = parse_lsblk(text, Some("/dev/sda2")).expect("parse lsblk");
        assert!(disks[0].system, "sda hosts the root source sda2: {disks:?}");
        assert!(
            disks[0].partitions.iter().all(|part| part.system),
            "every partition of the system disk is flagged: {:?}",
            disks[0].partitions
        );
        assert!(!disks[1].system, "the nvme disk is not the root disk");
        assert!(!disks[2].system);
        assert!(
            filter_candidates(&disks, Path::new("/home/user/reims"))
                .iter()
                .all(|candidate| !candidate.device_path.starts_with("/dev/sda")),
            "no sda device lists: {:?}",
            filter_candidates(&disks, Path::new("/home/user/reims"))
        );

        // The nvme naming family: nvme0n1p1 belongs to nvme0n1, and a
        // different namespace (nvme0n11) is not its partition.
        let disks = parse_lsblk(text, Some("/dev/nvme0n1p1")).expect("parse lsblk");
        assert!(disks[1].system, "nvme0n1 hosts the root source nvme0n1p1");
        assert!(disks[1].partitions[0].system);
        assert!(!disks[0].system);
        let disks = parse_lsblk(text, Some("/dev/nvme0n11")).expect("parse lsblk");
        assert!(
            disks.iter().all(|disk| !disk.system),
            "nvme0n11 is no listed disk's partition (or disk): {disks:?}"
        );
        // A mapper root source names no plain disk; the lsblk "/"
        // mountpoint stays the fallback signal for that shape.
        let disks = parse_lsblk(text, Some("/dev/mapper/cryptroot")).expect("parse lsblk");
        assert!(disks.iter().all(|disk| !disk.system), "{disks:?}");
    }

    #[test]
    fn device_belonging_and_root_source_parsing() {
        assert!(device_name_belongs_to_disk("sda", "sda"));
        assert!(device_name_belongs_to_disk("sda2", "sda"));
        assert!(device_name_belongs_to_disk("nvme0n1p2", "nvme0n1"));
        assert!(device_name_belongs_to_disk("mmcblk0p1", "mmcblk0"));
        assert!(!device_name_belongs_to_disk("nvme0n11", "nvme0n1"));
        assert!(!device_name_belongs_to_disk("nvme0n1p1", "nvme0n11"));
        assert!(!device_name_belongs_to_disk("sda1", "sdb"));
        assert!(!device_name_belongs_to_disk("sdb", "sd"));

        let mounts = "\
tmpfs /run tmpfs rw,nosuid 0 0
/dev/sda1 /boot/efi vfat rw 0 0
/dev/sda2 / ext4 rw,relatime 0 1
/dev/mapper/fancy / ext4 rw 0 0
";
        // The last stacked / mount wins, like the mount table itself.
        assert_eq!(
            root_source_from_mounts(mounts).as_deref(),
            Some("/dev/mapper/fancy")
        );
        assert_eq!(root_source_from_mounts("tmpfs /run tmpfs rw 0 0\n"), None);
        assert_eq!(root_source_from_mounts("garbage line\n/dev/sda1\n"), None);
        assert_eq!(root_source_from_mounts(""), None);
    }

    #[test]
    fn filter_probe_excludes_candidates_the_account_cannot_open() {
        // The Linux candidates, with the write-access probe injected:
        // a candidate the probe rejects never lists, partition and
        // whole-disk alike.
        let text = r#"{"blockdevices":[
            {"name":"sdb","type":"disk","size":"256060514304","mountpoints":[null],
             "ro":"0","model":"Camp","children":[
               {"name":"sdb1","type":"part","size":"100000000000","fstype":"apfs",
                "mountpoints":[null],"ro":"0",
                "parttype":"{7c3457ef-0000-11aa-aa11-00306543ecac}","partn":1},
               {"name":"sdb2","type":"part","size":"100000000000","fstype":"ntfs",
                "mountpoints":[null],"ro":"0","partn":2}]}]}"#;
        let disks = parse_lsblk(text, None).expect("parse lsblk");
        let root = Path::new("/home/user/reims");

        // No probe (the wrapper): everything lists, APFS first.
        let devices: Vec<String> = filter_candidates(&disks, root)
            .iter()
            .map(|c| c.device_path.clone())
            .collect();
        assert_eq!(
            devices,
            ["/dev/sdb1", "/dev/sdb", "/dev/sdb2"],
            "{devices:?}"
        );

        // The APFS partition is not openable read/write (wrong group):
        // it drops out; the whole disk and the other partition stay.
        let denied = |path: &str| path != "/dev/sdb1";
        let devices: Vec<String> = filter_candidates_with_probe(&disks, root, &denied)
            .iter()
            .map(|c| c.device_path.clone())
            .collect();
        assert_eq!(devices, ["/dev/sdb", "/dev/sdb2"], "{devices:?}");

        // Nothing openable: the listing is empty (the Doctor's
        // no-access finding, never a half-openable candidate).
        assert!(filter_candidates_with_probe(&disks, root, &|_| false).is_empty());
    }
}
