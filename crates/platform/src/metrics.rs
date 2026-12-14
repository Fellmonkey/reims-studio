//! Point-in-time host resource facts for the dashboard.
//!
//! The Doctor reports whether a host *can* run a VM; this module reports what
//! the host is doing *now*, so the launcher can draw resource meters without
//! inventing numbers. Every sample is best-effort: an unavailable probe leaves
//! its field at zero and the UI hides the corresponding meter instead of
//! showing a misleading empty bar.

use std::path::{Path, PathBuf};

use sysinfo::{Disks, Pid, ProcessesToUpdate, System};

/// One sample of the host's memory, CPU and storage.
///
/// All fields are plain values so they can cross the iced message channel and
/// be compared in tests without a renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMetrics {
    /// Physical memory installed, in MiB.
    pub total_memory_mib: u64,
    /// Memory the OS reports as available right now, in MiB.
    pub available_memory_mib: u64,
    /// Logical processors visible to this process.
    pub logical_cpus: usize,
    /// Physical cores, when the platform can report them.
    pub physical_cpus: Option<usize>,
    /// Total CPU load across all logical processors, 0..=100.
    pub cpu_usage_percent: u32,
    /// Capacity of the volume that contains the portable folder, in bytes.
    pub volume_total_bytes: u64,
    /// Free space on that volume, in bytes.
    pub volume_free_bytes: u64,
    /// Mount point of the volume, for the meter caption.
    pub volume_mount: String,
    /// Size of one tracked file (the VM disk) at sample time, in bytes.
    pub tracked_file_bytes: u64,
}

/// A volume candidate used by [`pick_volume`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Volume {
    mount: PathBuf,
    total: u64,
    free: u64,
}

/// Available memory in MiB right now, from a fresh `sysinfo` sample
/// (`0` when the sample cannot be taken). The one spelling both this
/// module's [`sample`] and the preflight Doctor's
/// `crate::preflight::available_memory_mib` share.
#[must_use]
pub fn available_memory_mib() -> u64 {
    match System::new_all() {
        Ok(system) => system.available_memory() / (1024 * 1024),
        Err(_) => 0,
    }
}

/// Samples the host once. Intended for a worker thread: `sysinfo` may enumerate
/// disks and processors, which is too slow for a render call.
pub fn sample(root: &Path, tracked_file: Option<&Path>) -> HostMetrics {
    let tracked_file_bytes = tracked_file
        .and_then(|path| std::fs::metadata(path).ok())
        .map_or(0, |metadata| metadata.len());
    let mut system = match System::new_all() {
        Ok(system) => system,
        Err(_) => return empty(tracked_file_bytes),
    };
    system.refresh_cpu_usage();
    let total_memory_mib = system.total_memory() / (1024 * 1024);
    let available_memory_mib = system.available_memory() / (1024 * 1024);
    let logical_cpus = system.cpus().len();
    let physical_cpus = System::physical_core_count().ok();
    #[expect(
        clippy::cast_possible_truncation,
        reason = "sysinfo reports a CPU percentage; the 0..=100 clamp and round() make it a small integral value before the saturating float cast"
    )]
    let cpu_usage_percent =
        u32::try_from(system.global_cpu_usage().clamp(0.0, 100.0).round() as i64).unwrap_or(0);
    let (volume_total_bytes, volume_free_bytes, volume_mount) = pick_volume(&volumes(), root)
        .map(|volume| {
            (
                volume.total,
                volume.free,
                volume.mount.to_string_lossy().into_owned(),
            )
        })
        .unwrap_or_default();
    HostMetrics {
        total_memory_mib,
        available_memory_mib,
        logical_cpus,
        physical_cpus,
        cpu_usage_percent,
        volume_total_bytes,
        volume_free_bytes,
        volume_mount,
        tracked_file_bytes,
    }
}

/// Free bytes on the volume that contains `root`, when it can be measured.
///
/// Compaction needs this before it writes a second copy of the disk; the
/// caller treats `None` as "unknown" and proceeds with the other guards.
pub fn free_bytes_at(root: &Path) -> Option<u64> {
    pick_volume(&volumes(), root).map(|volume| volume.free)
}

/// Every volume `sysinfo` reports, or an empty list when enumeration
/// fails: callers then keep their documented fallbacks ([`pick_volume`]
/// yields `None`, so [`sample`] zeroes the meter and [`free_bytes_at`]
/// reports "unknown").
fn volumes() -> Vec<Volume> {
    Disks::new_with_refreshed_list().map_or_else(
        |_| Vec::new(),
        |disks| {
            disks
                .iter()
                .map(|disk| Volume {
                    mount: disk.mount_point().to_path_buf(),
                    total: disk.total_space(),
                    free: disk.available_space(),
                })
                .collect()
        },
    )
}

/// A sample that says "not measured" instead of inventing host facts.
fn empty(tracked_file_bytes: u64) -> HostMetrics {
    HostMetrics {
        total_memory_mib: 0,
        available_memory_mib: 0,
        logical_cpus: 0,
        physical_cpus: None,
        cpu_usage_percent: 0,
        volume_total_bytes: 0,
        volume_free_bytes: 0,
        volume_mount: String::new(),
        tracked_file_bytes,
    }
}

/// Picks the longest mount point containing `root`.
///
/// The longest match wins: `/home` is more specific than `/`, and a nested
/// mount is the one whose free space actually limits the portable folder.
fn pick_volume<'a>(volumes: &'a [Volume], root: &Path) -> Option<&'a Volume> {
    let target = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let matching = volumes
        .iter()
        .filter(|volume| contains_path(volume.mount.as_path(), &target))
        .max_by_key(|volume| volume.mount.components().count());
    // A volume list that does not include the portable folder's mount point
    // still deserves a usable meter (e.g. a single-system-drive Windows host).
    matching.or_else(|| volumes.iter().max_by_key(|volume| volume.total))
}

/// Windows canonicalization prefixes paths with `\\?\`; `sysinfo` reports plain
/// drive roots. Compare normalized strings there and real path components on
/// other hosts.
pub(crate) fn contains_path(mount: &Path, target: &Path) -> bool {
    contains_path_mode(mount, target, cfg!(windows))
}

/// Pure containment check with an explicit host mode, so both branches are
/// table-tested on any host (see the `contains_path_mode` test below).
///
/// The windows branch is the original string normalization: strip a
/// leading `\\?\` (with `\\?\UNC\` unwrapping to `\\`), case-fold to
/// ASCII-lowercase, trim trailing separators from the mount, then require
/// equality or a separator-boundary prefix — so `C:\foo` contains
/// `C:\foo\bar` but not the sibling `C:\foobar`. The unix branch uses
/// real path components (`target.starts_with(mount)`), which gives the
/// same sibling guarantee and is case-sensitive.
fn contains_path_mode(mount: &Path, target: &Path, windows: bool) -> bool {
    if windows {
        let normalize = |path: &Path| {
            let text = path.to_string_lossy().replace("\\\\?\\UNC\\", "\\\\");
            text.replace("\\\\?\\", "").to_ascii_lowercase()
        };
        let mount = normalize(mount);
        let target = normalize(target);
        let root = mount.trim_end_matches(['\\', '/']);
        target == root
            || target.starts_with(&format!("{root}\\"))
            || target.starts_with(&format!("{root}/"))
    } else {
        target.starts_with(mount)
    }
}

/// Live sample of the VM's QEMU process, taken off the UI thread.
///
/// Unlike the host sample this reflects what the guest is *actually* using:
/// the dashboard's guest segment switches from the reserved vm.toml values to
/// these numbers once the VM runs.
#[derive(Debug, Clone, PartialEq)]
pub struct VmMetrics {
    /// Process id of the QEMU process.
    pub pid: u32,
    /// CPU usage as percent of one logical core. A guest using all of eight
    /// cores reports about 800.
    pub cpu_usage_percent: f32,
    /// Resident set size of the QEMU process, in MiB.
    pub rss_mib: u64,
}

/// Finds the running QEMU process for the VM, by name.
///
/// The launcher never owns QEMU (`reims-ctl` does), so there is no handle to
/// wait on; matching the well-known process name is the only portable signal.
pub fn find_qemu_pid() -> Option<u32> {
    let mut system = System::new_all().ok()?;
    system.refresh_processes(ProcessesToUpdate::All, true);
    qemu_process(&system).map(|process| process.pid().as_u32())
}

/// Whether the given pid is still a live QEMU process.
///
/// `reims-ctl` writes the pid it spawned into the VM's `qemu.pid`, which is the
/// launcher's VM-specific liveness signal. The name check keeps a recycled pid
/// belonging to an unrelated process from looking like a live guest.
pub fn qemu_process_is_alive(pid: u32) -> bool {
    let Ok(mut system) = System::new() else {
        return false;
    };
    system.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
    system
        .process(Pid::from_u32(pid))
        .is_some_and(|process| is_qemu_name(&process.name().to_string_lossy()))
}

/// When the given pid's process was created, when the platform reports it.
///
/// Lets the launcher adopt a QEMU process that outlived it (launcher closed
/// mid-run) and restore the VM's real start time instead of "just now".
pub fn process_created_at(pid: u32) -> Option<std::time::SystemTime> {
    let Ok(mut system) = System::new() else {
        return None;
    };
    system.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
    let process = system.process(Pid::from_u32(pid))?;
    let seconds = process.start_time();
    if seconds == 0 {
        return None;
    }
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
}

/// Samples the running QEMU process, if any.
pub fn sample_vm() -> Option<VmMetrics> {
    let mut system = System::new_all().ok()?;
    system.refresh_processes(ProcessesToUpdate::All, true);
    let process = qemu_process(&system)?;
    Some(VmMetrics {
        pid: process.pid().as_u32(),
        cpu_usage_percent: process.cpu_usage(),
        rss_mib: process.memory() / (1024 * 1024),
    })
}

fn qemu_process(system: &System) -> Option<&sysinfo::Process> {
    system
        .processes()
        .values()
        .find(|process| is_qemu_name(&process.name().to_string_lossy()))
}

/// QEMU's process names all carry `qemu` (`qemu-system-…` included, so
/// the broader needle subsumes the narrower one); a pidfile can outlive
/// its process.
fn is_qemu_name(name: &str) -> bool {
    name.contains("qemu")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        Volume, contains_path_mode, find_qemu_pid, free_bytes_at, is_qemu_name, pick_volume,
        process_created_at, qemu_process_is_alive, sample,
    };

    fn volume(mount: &str) -> Volume {
        Volume {
            mount: PathBuf::from(mount),
            total: 1_000,
            free: 400,
        }
    }

    #[test]
    fn the_most_specific_mount_containing_the_root_wins() {
        let volumes = [volume("/"), volume("/home"), volume("/other")];
        let picked = pick_volume(&volumes, Path::new("/home/user/reims"));
        assert_eq!(picked.map(|v| v.mount.as_path()), Some(Path::new("/home")));
    }

    #[test]
    fn an_unrelated_root_falls_back_to_the_largest_volume() {
        let mut small = volume("/mnt/small");
        small.total = 100;
        let mut large = volume("/mnt/large");
        large.total = 2_000;
        let volumes = [small, large];
        let picked = pick_volume(&volumes, Path::new("/home/user"));
        assert_eq!(
            picked.map(|v| v.mount.as_path()),
            Some(Path::new("/mnt/large"))
        );
    }

    /// Both containment modes run on any host: the windows branch is
    /// pure string normalization (long-path prefix, UNC unwrap, case
    /// fold, separator boundary), the unix branch is component-wise.
    #[test]
    fn contains_path_mode_both_branches_on_any_host() {
        struct Case {
            label: &'static str,
            mount: &'static str,
            target: &'static str,
            windows: bool,
            expected: bool,
        }
        let cases = [
            // Windows branch.
            Case {
                label: "windows: long-path target under trailing-slash drive root",
                mount: "C:\\",
                target: "\\\\?\\C:\\Users\\reims",
                windows: true,
                expected: true,
            },
            Case {
                label: "windows: long-path target not under a different drive",
                mount: "D:\\",
                target: "\\\\?\\C:\\Users\\reims",
                windows: true,
                expected: false,
            },
            Case {
                label: "windows: UNC long-path mount unwraps to plain UNC root",
                mount: "\\\\?\\UNC\\server\\share",
                target: "\\\\server\\share\\folder\\file",
                windows: true,
                expected: true,
            },
            Case {
                label: "windows: UNC long-path target unwraps and case-folds",
                mount: "\\\\server\\share",
                target: "\\\\?\\UNC\\SERVER\\share\\folder",
                windows: true,
                expected: true,
            },
            Case {
                label: "windows: case-folded drive path matches",
                mount: "C:\\Foo",
                target: "\\\\?\\c:\\fOO\\bar",
                windows: true,
                expected: true,
            },
            Case {
                label: "windows: sibling C:\\foobar is not under C:\\foo",
                mount: "C:\\foo",
                target: "C:\\foobar\\baz",
                windows: true,
                expected: false,
            },
            Case {
                label: "windows: trailing slash on mount still contains children",
                mount: "C:\\foo\\",
                target: "C:\\foo\\bar",
                windows: true,
                expected: true,
            },
            Case {
                label: "windows: mount equals target after normalization",
                mount: "C:\\foo",
                target: "\\\\?\\C:\\foo",
                windows: true,
                expected: true,
            },
            Case {
                label: "windows: forward-slash separator is a boundary too",
                mount: "C:/foo",
                target: "C:/foo/bar",
                windows: true,
                expected: true,
            },
            // Unix branch (component-wise, case-sensitive).
            Case {
                label: "unix: child under mount",
                mount: "/home/user",
                target: "/home/user/reims",
                windows: false,
                expected: true,
            },
            Case {
                label: "unix: filesystem root contains everything",
                mount: "/",
                target: "/etc/hosts",
                windows: false,
                expected: true,
            },
            Case {
                label: "unix: mount equals target",
                mount: "/home/user",
                target: "/home/user",
                windows: false,
                expected: true,
            },
            Case {
                label: "unix: trailing slash mount still contains children",
                mount: "/home/user/",
                target: "/home/user/reims",
                windows: false,
                expected: true,
            },
            Case {
                label: "unix: sibling component prefix is not containment",
                mount: "/home/us",
                target: "/home/user/reims",
                windows: false,
                expected: false,
            },
            Case {
                label: "unix: unrelated path is not contained",
                mount: "/home/user",
                target: "/home/other",
                windows: false,
                expected: false,
            },
        ];
        for case in cases {
            assert_eq!(
                contains_path_mode(Path::new(case.mount), Path::new(case.target), case.windows),
                case.expected,
                "case: {}",
                case.label
            );
        }
    }

    #[test]
    fn an_empty_disk_list_yields_no_volume() {
        assert!(pick_volume(&[], Path::new("/")).is_none());
    }

    #[test]
    fn own_process_has_a_creation_time_in_the_past() {
        let created = process_created_at(std::process::id()).expect("own pid creation time");
        assert!(created <= std::time::SystemTime::now());
        assert!(process_created_at(u32::MAX).is_none());
    }

    /// Entry-point smoke: a sample of the temp volume carries sane,
    /// internally consistent fields. No assertion depends on the host
    /// actually running QEMU or on specific machine sizes.
    #[test]
    fn sample_of_temp_dir_is_sane() {
        let root = std::env::temp_dir();
        let tracked = root.join(format!(
            "reims-platform-metrics-sample-{}.bin",
            std::process::id()
        ));
        std::fs::write(&tracked, b"tracked-bytes").expect("tracked fixture");
        let metrics = sample(&root, Some(&tracked));
        let _ = std::fs::remove_file(&tracked);
        assert_eq!(metrics.tracked_file_bytes, 13);
        assert!(metrics.cpu_usage_percent <= 100);
        if metrics.total_memory_mib > 0 {
            assert!(metrics.available_memory_mib <= metrics.total_memory_mib);
        }
        if metrics.volume_total_bytes > 0 {
            assert!(metrics.volume_free_bytes <= metrics.volume_total_bytes);
            assert!(!metrics.volume_mount.is_empty());
        }
        // Missing tracked file and missing root still sample (zeroed
        // fields), never panic.
        let missing = sample(&root, Some(&root.join("reims-no-such-tracked-file.bin")));
        assert_eq!(missing.tracked_file_bytes, 0);
    }

    #[test]
    fn free_bytes_at_temp_dir_is_some() {
        assert!(free_bytes_at(&std::env::temp_dir()).is_some());
    }

    /// `find_qemu_pid` is a best-effort name scan: with no QEMU running
    /// it yields `None`, and either way it must simply return.
    #[test]
    fn find_qemu_pid_smoke_returns_without_panic() {
        let _ = find_qemu_pid();
    }

    /// Liveness is a name-checked lookup: a recycled/dead pid is never
    /// alive, and this test process is alive exactly when its own name
    /// carries `qemu` (it normally does not, so the answer is `false`
    /// for the test binary itself rather than a blanket `true`).
    #[test]
    fn qemu_liveness_is_name_checked_and_dead_pids_are_dead() {
        assert!(!qemu_process_is_alive(u32::MAX));
        let exe_name = std::env::current_exe()
            .ok()
            .and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        assert_eq!(
            qemu_process_is_alive(std::process::id()),
            is_qemu_name(&exe_name),
            "own process liveness must follow its name ({exe_name})"
        );
    }

    #[test]
    fn qemu_name_matching_covers_system_binaries() {
        assert!(is_qemu_name("qemu-system-x86_64"));
        assert!(is_qemu_name("qemu-system-x86_64.exe"));
        assert!(is_qemu_name("qemu"));
        assert!(!is_qemu_name("reims-studio"));
        assert!(!is_qemu_name(""));
    }
}
