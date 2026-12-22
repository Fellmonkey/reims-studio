//! Point-in-time host resource facts for the dashboard.
//!
//! The Doctor reports whether a host *can* run a VM; this module reports what
//! the host is doing *now*, so the launcher can draw resource meters without
//! inventing numbers. Every sample is best-effort: an unavailable probe leaves
//! its field at zero and the UI hides the corresponding meter instead of
//! showing a misleading empty bar.
//!
//! The dashboard samples every couple of seconds, so each probe keeps only the
//! work that must happen per sample: one persistent `sysinfo::System` carries
//! the CPU counters between samples, the disk list is cached, and pid queries
//! ask the OS about exactly one process instead of snapshotting the whole
//! process table.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use sysinfo::{
    CpuRefreshKind, DiskRefreshKind, Disks, MemoryRefreshKind, ProcessRefreshKind,
    ProcessesToUpdate, RefreshKind, System,
};

use crate::proc::lock_unpoisoned;

/// One MiB in bytes: every memory figure is reported in whole MiB.
const MIB: u64 = 1024 * 1024;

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

/// A volume candidate used by [`pick_volume_index`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Volume {
    mount: PathBuf,
    total: u64,
    free: u64,
}

impl Volume {
    /// Caches one `sysinfo` disk entry as a volume candidate.
    fn from_disk(disk: &sysinfo::Disk) -> Self {
        Self {
            mount: disk.mount_point().to_path_buf(),
            total: disk.total_space(),
            free: disk.available_space(),
        }
    }
}

/// Available memory in MiB right now, from a `sysinfo` sample
/// (`0` when the sample cannot be taken). The one spelling both this
/// module's [`sample`] and the preflight Doctor's
/// `crate::preflight::available_memory_mib` share.
#[must_use]
pub fn available_memory_mib() -> u64 {
    match System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    ) {
        Ok(system) => system.available_memory() / MIB,
        Err(_) => 0,
    }
}

/// How often the cached disk list is re-enumerated. Mounts change rarely
/// (hot-plug, network drives); between refreshes a sample re-reads only the
/// picked volume's space.
const DISK_LIST_TTL: Duration = Duration::from_secs(30);

/// The longest CPU refresh interval reported as-is. The dashboard samples
/// every 2-5 s while visible, so a longer gap means the sampler was hidden
/// and the next delta would be an average over the whole gap, not the
/// meters' recent load.
const MAX_CPU_SAMPLE_GAP: Duration = Duration::from_secs(10);

/// Persistent state behind [`sample`] and [`free_bytes_at`].
///
/// One `System` kept across calls preserves the CPU counters, so every sample
/// after the first reports the usage of the interval since the previous one -
/// a fresh `System` can never produce a real delta. After a long gap (the
/// dashboard was hidden) the counters are re-baselined instead of reporting a
/// gap-wide average (see [`MAX_CPU_SAMPLE_GAP`]). The disk list is
/// enumerated once and re-listed on a [`DISK_LIST_TTL`], the canonicalized
/// root is memoized (it only changes when the caller changes the folder), and
/// the immutable CPU topology is cached at construction.
struct HostSampler {
    system: System,
    disks: Option<Disks>,
    volumes: Vec<Volume>,
    disks_refreshed: Option<Instant>,
    canonical_root: Option<(PathBuf, PathBuf)>,
    physical_cpus: Option<usize>,
    /// When the CPU counters were last refreshed. The sampler only runs
    /// while the dashboard is visible, so a long gap makes the next
    /// `sysinfo` delta an average over the hidden time.
    last_cpu_refresh: Option<Instant>,
    /// Last real CPU reading, kept across a long gap while the counters
    /// re-baseline.
    last_cpu_percent: u32,
}

impl HostSampler {
    fn new() -> Option<Self> {
        let system = System::new_with_specifics(
            RefreshKind::nothing()
                .with_memory(MemoryRefreshKind::nothing().with_ram())
                .with_cpu(CpuRefreshKind::nothing()),
        )
        .ok()?;
        Some(Self {
            system,
            disks: None,
            volumes: Vec::new(),
            disks_refreshed: None,
            canonical_root: None,
            physical_cpus: System::physical_core_count().ok(),
            last_cpu_refresh: None,
            last_cpu_percent: 0,
        })
    }

    fn sample(&mut self, root: &Path, tracked_file_bytes: u64) -> HostMetrics {
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let cpu_usage_percent = self.refresh_cpu_percent();
        let total_memory_mib = self.system.total_memory() / MIB;
        let available_memory_mib = self.system.available_memory() / MIB;
        let logical_cpus = self.system.cpus().len();
        let (volume_total_bytes, volume_free_bytes, volume_mount) = self
            .volume_at(root)
            .map(|(total, free, mount)| (total, free, mount.to_string_lossy().into_owned()))
            .unwrap_or_default();
        HostMetrics {
            total_memory_mib,
            available_memory_mib,
            logical_cpus,
            physical_cpus: self.physical_cpus,
            cpu_usage_percent,
            volume_total_bytes,
            volume_free_bytes,
            volume_mount,
            tracked_file_bytes,
        }
    }

    /// Refreshes the CPU counters and reports the usage of the interval
    /// since the previous refresh.
    ///
    /// After a long gap (dashboard hidden) the delta would average the
    /// whole gap, so the counters are refreshed once to re-baseline and
    /// the last known value is reported instead; the next sample covers a
    /// short interval again.
    fn refresh_cpu_percent(&mut self) -> u32 {
        let now = Instant::now();
        let stale = self
            .last_cpu_refresh
            .is_none_or(|at| now.duration_since(at) > MAX_CPU_SAMPLE_GAP);
        self.last_cpu_refresh = Some(now);
        self.system.refresh_cpu_usage();
        if stale {
            return self.last_cpu_percent;
        }
        let percent = host_cpu_percent(self.system.global_cpu_usage());
        self.last_cpu_percent = percent;
        percent
    }

    /// The canonical folder path, memoized per caller path: canonicalize
    /// touches the filesystem, so it must not rerun for every volume (or
    /// every sample) while the folder stays the same.
    fn canonical_root(&mut self, root: &Path) -> PathBuf {
        let stale = self
            .canonical_root
            .as_ref()
            .is_none_or(|(input, _)| input != root);
        if stale {
            let resolved = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            self.canonical_root = Some((root.to_path_buf(), resolved));
        }
        match &self.canonical_root {
            Some((_, resolved)) => resolved.clone(),
            None => root.to_path_buf(),
        }
    }

    /// Re-enumerates the disk list when the cached one may be stale. A failed
    /// enumeration keeps the previous list and retries after another
    /// [`DISK_LIST_TTL`] instead of on every sample.
    fn refresh_disks_if_stale(&mut self) {
        let stale = self
            .disks_refreshed
            .is_none_or(|at| at.elapsed() >= DISK_LIST_TTL);
        if !stale {
            return;
        }
        self.disks_refreshed = Some(Instant::now());
        let Ok(disks) = Disks::new_with_refreshed_list() else {
            return;
        };
        self.volumes = disks.iter().map(Volume::from_disk).collect();
        self.disks = Some(disks);
    }

    /// Drops the cached disk list so the next query re-enumerates. Used
    /// when a cached volume no longer refreshes: keeping it would answer
    /// with a removed volume's last free space until the TTL expires.
    fn forget_disks(&mut self) {
        self.disks = None;
        self.volumes.clear();
        self.disks_refreshed = None;
    }

    /// Total/free bytes and mount point of the volume containing `root`,
    /// re-reading only the picked volume's space.
    ///
    /// `None` when no volume can be listed, matching the previous
    /// empty-list answer (the meter is then zeroed by the caller). A failed
    /// re-read of the picked volume also drops the cached list, so a
    /// removed volume cannot keep answering from cache.
    fn volume_at(&mut self, root: &Path) -> Option<(u64, u64, PathBuf)> {
        self.refresh_disks_if_stale();
        let target = self.canonical_root(root);
        let index = pick_volume_index(&self.volumes, &target)?;
        let refreshed = {
            let disk = self.disks.as_mut()?.get_mut(index)?;
            disk.refresh_specifics(DiskRefreshKind::nothing().with_storage())
                .then(|| {
                    (
                        disk.total_space(),
                        disk.available_space(),
                        disk.mount_point().to_path_buf(),
                    )
                })
        };
        let Some((total, free, mount)) = refreshed else {
            self.forget_disks();
            return None;
        };
        if let Some(volume) = self.volumes.get_mut(index) {
            volume.total = total;
            volume.free = free;
        }
        Some((total, free, mount))
    }
}

/// The process-wide sampler, created on first use.
fn host_sampler() -> Option<&'static Mutex<HostSampler>> {
    static SAMPLER: OnceLock<Option<Mutex<HostSampler>>> = OnceLock::new();
    SAMPLER
        .get_or_init(|| HostSampler::new().map(Mutex::new))
        .as_ref()
}

/// Rounds a `sysinfo` percentage into the meter's integral 0..=100.
fn host_cpu_percent(usage: f32) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the 0..=100 clamp and round() make it a small integral value before the saturating float cast"
    )]
    let rounded = usage.clamp(0.0, 100.0).round() as i64;
    u32::try_from(rounded).unwrap_or(0)
}

/// Samples the host once. Intended for a worker thread: only the first call
/// enumerates disks and processors, later calls refresh the counters the
/// meters show.
pub fn sample(root: &Path, tracked_file: Option<&Path>) -> HostMetrics {
    let tracked_file_bytes = tracked_file
        .and_then(|path| std::fs::metadata(path).ok())
        .map_or(0, |metadata| metadata.len());
    let Some(sampler) = host_sampler() else {
        return empty(tracked_file_bytes);
    };
    lock_unpoisoned(sampler).sample(root, tracked_file_bytes)
}

/// Free bytes on the volume that contains `root`, when it can be measured.
///
/// Compaction needs this before it writes a second copy of the disk; the
/// caller treats `None` as "unknown" and proceeds with the other guards.
pub fn free_bytes_at(root: &Path) -> Option<u64> {
    let sampler = host_sampler()?;
    lock_unpoisoned(sampler)
        .volume_at(root)
        .map(|(_, free, _)| free)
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

/// Picks the index of the longest mount point containing `target`.
///
/// The longest match wins: `/home` is more specific than `/`, and a nested
/// mount is the one whose free space actually limits the portable folder.
/// `target` is already canonicalized by the caller. A volume list that does
/// not include the folder's mount point still deserves a usable meter (e.g.
/// a single-system-drive Windows host), so the largest volume is the
/// fallback.
fn pick_volume_index(volumes: &[Volume], target: &Path) -> Option<usize> {
    let matching = volumes
        .iter()
        .enumerate()
        .filter(|(_, volume)| contains_path(volume.mount.as_path(), target))
        .max_by_key(|(_, volume)| volume.mount.components().count());
    matching
        .or_else(|| {
            volumes
                .iter()
                .enumerate()
                .max_by_key(|(_, volume)| volume.total)
        })
        .map(|(index, _)| index)
}

/// Whether `mount` contains `target`, with the host's path semantics.
pub(crate) fn contains_path(mount: &Path, target: &Path) -> bool {
    contains_path_mode(mount, target, cfg!(windows))
}

/// Pure containment check with an explicit host mode, so both branches are
/// table-tested on any host (see the `contains_path_mode` test below).
///
/// The windows branch splits the path text on both separators and compares
/// components ASCII-case-insensitively, unwrapping the long-path (`\\?\`)
/// and verbatim UNC prefixes first - the same matching the previous
/// whole-string normalization produced, without allocating a lowercased
/// copy of every mount and target per volume. It deliberately does not use
/// [`std::path::Component`]: that parses by the *host's* rules, so on Linux
/// a `C:\` mount would never be a prefix. The unix branch is
/// `target.starts_with(mount)`.
fn contains_path_mode(mount: &Path, target: &Path, windows: bool) -> bool {
    if !windows {
        return target.starts_with(mount);
    }
    let mount = mount.to_string_lossy();
    let target = target.to_string_lossy();
    let mut mount = windows_parts(&mount);
    let mut target = windows_parts(&target);
    loop {
        match (mount.next(), target.next()) {
            (None, _) => return true,
            (Some(expected), Some(actual)) if expected.eq_ignore_ascii_case(actual) => {}
            _ => return false,
        }
    }
}

/// Components of a Windows path, independent of the host: both `\` and `/`
/// separate, empty and `.` parts are skipped, and the `\\?\` and
/// `\\?\UNC\` spellings start at their plain equivalents.
fn windows_parts(text: &str) -> impl Iterator<Item = &str> {
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    let text = match text.get(..4) {
        Some(head) if head.eq_ignore_ascii_case("UNC\\") => &text[4..],
        _ => text,
    };
    text.split(['\\', '/'])
        .filter(|part| !part.is_empty() && *part != ".")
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
/// The scan is one minimal process-list refresh: names are all it reads.
/// Callers that know the VM folder prefer its `qemu.pid` (checked with
/// [`qemu_process_is_alive`]) and use this scan only as the fallback; with
/// several `qemu-system` processes running the answer is `None`, never one
/// picked arbitrarily.
///
/// `None` therefore means "no or several matches", not "the VM stopped":
/// when a pidfile answer exists it is authoritative, and this ambiguity is
/// only a "cannot tell which process" for a caller with no VM folder.
pub fn find_qemu_pid() -> Option<u32> {
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    unique_qemu_process(&system).map(|process| process.pid().as_u32())
}

/// Whether the given pid is still a live QEMU process.
///
/// `reims-ctl` writes the pid it spawned into the VM's `qemu.pid`, which is the
/// launcher's VM-specific liveness signal. The name check keeps a recycled pid
/// belonging to an unrelated process from looking like a live guest. The
/// query touches only that pid: `OpenProcess` on Windows, one `/proc/<pid>`
/// read on Linux - never a process-table snapshot. When the OS refuses the
/// handle (another user's, elevated or protected process), Windows falls back
/// to a toolhelp name lookup so a live QEMU is not reported dead.
pub fn qemu_process_is_alive(pid: u32) -> bool {
    qemu_process_is_alive_with(&HostProcessFacts, pid)
}

/// [`qemu_process_is_alive`] over an injectable per-pid source.
fn qemu_process_is_alive_with(facts: &dyn ProcessFacts, pid: u32) -> bool {
    facts.name(pid).is_some_and(|name| is_qemu_name(&name))
}

/// When the given pid's process was created, when the platform reports it.
///
/// Lets the launcher adopt a QEMU process that outlived it (launcher closed
/// mid-run) and restore the VM's real start time instead of "just now".
/// Like [`qemu_process_is_alive`], one pid is queried. A process the OS
/// refuses to open degrades to `None` (unknown): no handle-free Win32
/// query reports a creation time, and callers already handle an unknown
/// start explicitly (fall back to now, or "cannot prove a mismatch").
pub fn process_created_at(pid: u32) -> Option<SystemTime> {
    process_created_at_with(&HostProcessFacts, pid)
}

/// [`process_created_at`] over an injectable per-pid source.
fn process_created_at_with(facts: &dyn ProcessFacts, pid: u32) -> Option<SystemTime> {
    facts.created_at(pid)
}

/// Persistent state behind [`sample_vm`].
///
/// One `System` is kept across polls so the per-process CPU counters
/// survive between refreshes (a fresh `System` starts every counter at zero
/// and can only ever report 0 % for the guest), and the CPU topology is
/// initialized up front because `sysinfo` scales process CPU usage by the
/// number of known CPUs. The adopted pid is cached too: while the VM runs,
/// a poll refreshes exactly that process instead of rescanning the whole
/// process table.
struct VmSampler {
    system: System,
    /// The QEMU process adopted by the last full scan, while it stays live.
    pid: Option<sysinfo::Pid>,
}

impl VmSampler {
    fn new() -> Option<Self> {
        let system =
            System::new_with_specifics(RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing()))
                .ok()?;
        Some(Self { system, pid: None })
    }

    /// Refreshes the tracked process and returns its metrics.
    ///
    /// A cached pid is refreshed alone; when it no longer names a live
    /// `qemu-system` image, one full scan runs and adopts a *unique*
    /// match. None or several matches yield `None`: an ambiguous table
    /// must never be resolved by picking one process.
    fn sample(&mut self) -> Option<VmMetrics> {
        let refresh = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .without_tasks();
        if let Some(pid) = self.pid {
            self.system
                .refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh);
            if let Some(metrics) = self
                .system
                .process(pid)
                .filter(|process| is_qemu_name(&process.name().to_string_lossy()))
                .map(vm_metrics)
            {
                return Some(metrics);
            }
            self.pid = None;
        }
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
        let pid = unique_qemu_process(&self.system)?.pid();
        self.pid = Some(pid);
        self.system.process(pid).map(vm_metrics)
    }
}

/// One process's guest-facing metrics.
fn vm_metrics(process: &sysinfo::Process) -> VmMetrics {
    VmMetrics {
        pid: process.pid().as_u32(),
        cpu_usage_percent: process.cpu_usage(),
        rss_mib: process.memory() / MIB,
    }
}

/// The process-wide VM sampler, created on first use.
fn vm_sampler() -> Option<&'static Mutex<VmSampler>> {
    static SAMPLER: OnceLock<Option<Mutex<VmSampler>>> = OnceLock::new();
    SAMPLER
        .get_or_init(|| VmSampler::new().map(Mutex::new))
        .as_ref()
}

/// Samples the running QEMU process, if any.
///
/// The persistent `System` makes the CPU figure the delta since the previous
/// poll (the first poll after boot is the baseline and reports 0), and the
/// cached pid keeps later polls to one per-process refresh.
///
/// `None` means "no unique `qemu-system` process": either none is running or
/// several are, in which case the scan refuses to pick one. It is not proof
/// that this VM stopped; a caller that knows the VM folder reads its
/// `qemu.pid` and checks it with [`qemu_process_is_alive`] instead.
pub fn sample_vm() -> Option<VmMetrics> {
    let sampler = vm_sampler()?;
    lock_unpoisoned(sampler).sample()
}

/// The only item matching `matches`, or `None` when none or several do:
/// an ambiguous list must never be resolved by picking one arbitrarily.
fn unique_match<T>(items: impl IntoIterator<Item = T>, matches: impl Fn(&T) -> bool) -> Option<T> {
    let mut matching = items.into_iter().filter(matches);
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

/// The one running QEMU system emulator, or `None` when none or several.
fn unique_qemu_process(system: &System) -> Option<&sysinfo::Process> {
    unique_match(system.processes().values(), |process| {
        is_qemu_name(&process.name().to_string_lossy())
    })
}

/// Whether `name` is a QEMU *system emulator* image:
/// `qemu-system-<target>` with an optional `.exe`.
///
/// Other `qemu*` tools (`qemu-img`, which this very app runs for disk work,
/// `qemu-ga`, `qemu-io`, …) never match, so a helper process can never be
/// taken for the VM. Linux truncates `comm` to 15 characters
/// (`qemu-system-x86`), so the target is not required to be complete.
fn is_qemu_name(name: &str) -> bool {
    let name = name.trim();
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name.strip_prefix("qemu-system-").is_some_and(|target| {
        !target.is_empty()
            && target
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    })
}

/// Per-pid process facts the liveness and creation-time probes need.
///
/// The real source answers from one OS query per pid: `OpenProcess` on
/// Windows, one `/proc/<pid>` read on Linux. The trait is the seam tests
/// count through - a query must touch exactly the requested pid, never
/// enumerate the process table.
trait ProcessFacts {
    /// Short executable name of `pid`'s process, when it exists and the
    /// caller may read it.
    fn name(&self, pid: u32) -> Option<String>;

    /// When `pid`'s process was created, when the platform reports it.
    fn created_at(&self, pid: u32) -> Option<SystemTime>;
}

/// The host's own process facts (see [`ProcessFacts`]).
struct HostProcessFacts;

impl ProcessFacts for HostProcessFacts {
    fn name(&self, pid: u32) -> Option<String> {
        process_name(pid)
    }

    fn created_at(&self, pid: u32) -> Option<SystemTime> {
        process_start_time(pid)
    }
}

/// Short executable name of `pid`, matching what `sysinfo` reported before:
/// the toolhelp `szExeFile` on Windows, the `/proc/<pid>` comm name on
/// Linux. `None` when the process is gone or not readable.
fn process_name(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        match ProcessHandle::open(pid) {
            Ok(handle) => image_file_name(&handle),
            // A refused handle does not mean the process is gone: an
            // elevated, cross-session or protected QEMU still runs. The
            // handle-free toolhelp snapshot still names it, so the name
            // check keeps its answer.
            Err(OpenFailure::AccessDenied) => toolhelp_process_name(pid),
            Err(OpenFailure::Gone) => None,
        }
    }
    #[cfg(target_os = "linux")]
    {
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        // comm is the same field /proc/<pid>/stat carries: one trailing
        // newline, kernel-truncated to TASK_COMM_LEN.
        Some(comm.trim_end_matches('\n').to_owned())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        use sysinfo::Pid;

        // Other hosts keep the previous sysinfo path.
        let mut system = System::new().ok()?;
        system.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
        system
            .process(Pid::from_u32(pid))
            .map(|process| process.name().to_string_lossy().into_owned())
    }
}

/// Final path component of the image behind an open process handle.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "the Win32 image-name query; its unsafe block carries the SAFETY invariant"
)]
fn image_file_name(handle: &ProcessHandle) -> Option<String> {
    use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;

    // Large enough for any realistic image path; a longer path fails the
    // call, which answers "unknown" rather than a wrong name.
    let mut buffer = [0u16; 1024];
    let mut size = u32::try_from(buffer.len()).ok()?;
    // SAFETY: `handle` is a live process handle opened for query access,
    // `buffer` is a valid writable array of `size` u16s and `size` points
    // at its length, which the API updates on success.
    let ok = unsafe { QueryFullProcessImageNameW(handle.0, 0, buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return None;
    }
    let length = usize::try_from(size).ok()?;
    let path = crate::wide::utf16z_lossy(buffer.get(..length)?);
    // Only the final component matters: the name check is the same short
    // executable name toolhelp reports.
    Some(
        path.rsplit(['\\', '/'])
            .next()
            .unwrap_or(path.as_str())
            .to_owned(),
    )
}

/// Short executable name of `pid` from a toolhelp snapshot: the
/// handle-free fallback when `OpenProcess` is denied. Toolhelp can only
/// walk the whole process list, so this runs only for a pid the cheap
/// per-pid open already failed to reach for access reasons.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "the toolhelp snapshot walk; each unsafe block carries its SAFETY invariant"
)]
fn toolhelp_process_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    let Ok(entry_size) = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()) else {
        return None;
    };
    // SAFETY: no pointer arguments; the returned handle is either
    // INVALID_HANDLE_VALUE (rejected below) or an owned snapshot closed
    // exactly once after the walk.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let name = toolhelp_name_in(snapshot, pid, entry_size);
    // SAFETY: `snapshot` came from CreateToolhelp32Snapshot and is closed
    // exactly once here.
    unsafe {
        CloseHandle(snapshot);
    }
    name
}

/// Walks an open toolhelp snapshot for `pid`'s executable name.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "the toolhelp entry walk; each unsafe block carries its SAFETY invariant"
)]
fn toolhelp_name_in(
    snapshot: windows_sys::Win32::Foundation::HANDLE,
    pid: u32,
    entry_size: u32,
) -> Option<String> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        PROCESSENTRY32W, Process32FirstW, Process32NextW,
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: entry_size,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: `snapshot` is a live snapshot handle and `entry` is a valid,
    // properly aligned PROCESSENTRY32W whose dwSize is set as the API
    // requires.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32ProcessID == pid {
            return Some(crate::wide::utf16z_lossy(&entry.szExeFile));
        }
        // SAFETY: same live snapshot and valid entry as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    None
}

/// Creation time of `pid`, matching what `sysinfo` reported before.
#[cfg_attr(
    windows,
    expect(
        unsafe_code,
        reason = "the Win32 process probe below; its unsafe block carries the SAFETY invariant"
    )
)]
fn process_start_time(pid: u32) -> Option<SystemTime> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetProcessTimes;

        /// 100 ns units per second: the FILETIME unit.
        const FILETIME_UNITS_PER_SECOND: u64 = 10_000_000;
        /// Seconds between the Windows epoch (1601-01-01) and the Unix epoch.
        const WINDOWS_EPOCH_OFFSET_SECONDS: u64 = 11_644_473_600;

        let handle = match ProcessHandle::open(pid) {
            Ok(handle) => handle,
            // Explicit degrade: a refused handle leaves the creation time
            // unknown (`None`), never guessed. Toolhelp carries no
            // creation time, and the callers already treat an unknown
            // start as "cannot prove a mismatch"/fall back to now.
            Err(OpenFailure::AccessDenied | OpenFailure::Gone) => return None,
        };
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: `handle` is live for query access and each pointer is a
        // valid, distinct, properly aligned FILETIME the API fills in.
        let ok =
            unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) };
        if ok == 0 {
            return None;
        }
        let hundred_nanos =
            (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let unix_seconds = (hundred_nanos / FILETIME_UNITS_PER_SECOND)
            .saturating_sub(WINDOWS_EPOCH_OFFSET_SECONDS);
        if unix_seconds == 0 {
            return None;
        }
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(unix_seconds))
    }
    #[cfg(target_os = "linux")]
    {
        /// Linux exposes /proc times in USER_HZ, fixed at 100 ticks/second.
        const USER_HZ: u64 = 100;
        // /proc/<pid>/stat field 22 is the start time in clock ticks since
        // boot. Field 2 (comm) is parenthesized and may contain spaces, so
        // fields are counted after the last ')' (field 22 is the 20th there).
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_comm = stat.rsplit_once(')')?.1;
        let start_ticks: u64 = after_comm.split_whitespace().nth(19)?.parse().ok()?;
        // Same arithmetic sysinfo used: whole seconds since boot, truncated to
        // the second, added to the boot time.
        let seconds = start_ticks / USER_HZ + boot_time_seconds().unwrap_or(0);
        if seconds == 0 {
            return None;
        }
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        use sysinfo::Pid;

        // Other hosts keep the previous sysinfo path.
        let mut system = System::new().ok()?;
        system.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
        let seconds = system.process(Pid::from_u32(pid))?.start_time();
        if seconds == 0 {
            return None;
        }
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
    }
}

/// Boot time in whole Unix seconds, read from `/proc/stat` exactly as
/// sysinfo reads it (Linux only; the callers are in `/proc`-based probes).
#[cfg(target_os = "linux")]
fn boot_time_seconds() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    stat.lines()
        .find_map(|line| line.strip_prefix("btime ")?.trim().parse().ok())
}

/// Why a process handle could not be opened.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenFailure {
    /// The process does not exist (or the pid is not valid): nothing to
    /// name or time.
    Gone,
    /// The process exists but the OS refused the handle (elevated,
    /// another user or session, protected process): existence needs a
    /// handle-free query.
    AccessDenied,
}

/// An owned process handle, closed exactly once on drop.
#[cfg(windows)]
struct ProcessHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "the Win32 process handle probe; its unsafe block carries the SAFETY invariant"
)]
impl ProcessHandle {
    /// Opens `pid` with query access, distinguishing a gone process from
    /// one the caller may not inspect.
    fn open(pid: u32) -> Result<Self, OpenFailure> {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        // SAFETY: no pointer arguments; a returned handle is owned by the
        // wrapper and closed exactly once in its Drop.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !handle.is_null() {
            return Ok(Self(handle));
        }
        // SAFETY: reads the calling thread's last-error value, which the
        // OpenProcess call just above set; no pointers involved.
        let error = unsafe { GetLastError() };
        Err(if error == ERROR_ACCESS_DENIED {
            OpenFailure::AccessDenied
        } else {
            OpenFailure::Gone
        })
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "closes the owned process handle; the unsafe block states why it is valid"
)]
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;

        // SAFETY: the handle came from OpenProcess and is closed once here.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime};

    use sysinfo::{
        CpuRefreshKind, Disks, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System,
    };

    #[cfg(windows)]
    use super::toolhelp_process_name;
    use super::{
        HostSampler, MAX_CPU_SAMPLE_GAP, ProcessFacts, Volume, contains_path_mode, find_qemu_pid,
        free_bytes_at, is_qemu_name, pick_volume_index, process_created_at,
        process_created_at_with, process_name, qemu_process_is_alive, qemu_process_is_alive_with,
        sample, unique_match, vm_sampler,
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
        let picked = pick_volume_index(&volumes, Path::new("/home/user/reims"));
        assert_eq!(
            picked.map(|index| volumes[index].mount.as_path()),
            Some(Path::new("/home"))
        );
    }

    #[test]
    fn an_unrelated_root_falls_back_to_the_largest_volume() {
        let mut small = volume("/mnt/small");
        small.total = 100;
        let mut large = volume("/mnt/large");
        large.total = 2_000;
        let volumes = [small, large];
        let picked = pick_volume_index(&volumes, Path::new("/home/user"));
        assert_eq!(
            picked.map(|index| volumes[index].mount.as_path()),
            Some(Path::new("/mnt/large"))
        );
    }

    /// Both containment modes run on any host: the windows branch is
    /// component comparison (long-path prefix, UNC unwrap, case fold,
    /// separator boundary), the unix branch is `Path::starts_with`.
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
        assert!(pick_volume_index(&[], Path::new("/")).is_none());
    }

    #[test]
    fn own_process_has_a_creation_time_in_the_past() {
        let created = process_created_at(std::process::id()).expect("own pid creation time");
        assert!(created <= SystemTime::now());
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
        let _ = super::sample_vm();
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
    fn qemu_name_matching_covers_only_system_emulators() {
        assert!(is_qemu_name("qemu-system-x86_64"));
        assert!(is_qemu_name("qemu-system-x86_64.exe"));
        // Linux truncates comm to 15 characters.
        assert!(is_qemu_name("qemu-system-x86"));
        assert!(is_qemu_name("qemu-system-aarch64"));
        // Other qemu tools never match - qemu-img is run by this very app.
        assert!(!is_qemu_name("qemu-img"));
        assert!(!is_qemu_name("qemu-ga"));
        assert!(!is_qemu_name("qemu-io"));
        assert!(!is_qemu_name("qemu"));
        assert!(!is_qemu_name("qemu-system-"));
        assert!(!is_qemu_name("my-qemu-system-x86_64"));
        assert!(!is_qemu_name("reims-studio"));
        assert!(!is_qemu_name(""));
    }

    /// Several matching processes are ambiguous: the scan must answer
    /// `None` instead of picking one (two VMs, or a VM plus a stale twin).
    #[test]
    fn an_ambiguous_process_list_names_no_qemu() {
        let names = ["qemu-system-x86_64", "qemu-img"];
        assert_eq!(
            unique_match(names, |name| is_qemu_name(name)),
            Some("qemu-system-x86_64")
        );
        let names = ["qemu-system-x86_64", "qemu-system-aarch64"];
        assert_eq!(
            unique_match(names, |name| is_qemu_name(name)),
            None,
            "two qemu-system processes must not resolve to one"
        );
        let names = ["qemu-img", "qemu-ga"];
        assert_eq!(unique_match(names, |name| is_qemu_name(name)), None);
        let empty: [&str; 0] = [];
        assert_eq!(unique_match(empty, |name| is_qemu_name(name)), None);
    }

    /// Records every pid a query asks the source about.
    #[derive(Default)]
    struct CountingFacts {
        name: Option<&'static str>,
        created: Option<SystemTime>,
        asked: RefCell<Vec<(u32, &'static str)>>,
    }

    impl ProcessFacts for CountingFacts {
        fn name(&self, pid: u32) -> Option<String> {
            self.asked.borrow_mut().push((pid, "name"));
            self.name.map(str::to_owned)
        }

        fn created_at(&self, pid: u32) -> Option<SystemTime> {
            self.asked.borrow_mut().push((pid, "created_at"));
            self.created
        }
    }

    /// The hot-path guarantee: a liveness or creation-time query asks about
    /// exactly the requested pid, so the real source does one OS call instead
    /// of a whole-process-table snapshot.
    #[test]
    fn a_pid_query_touches_only_the_requested_pid() {
        let facts = CountingFacts {
            name: Some("qemu-system-x86_64"),
            created: Some(SystemTime::UNIX_EPOCH),
            ..CountingFacts::default()
        };
        assert!(qemu_process_is_alive_with(&facts, 4242));
        assert_eq!(
            facts.asked.borrow().as_slice(),
            &[(4242, "name")],
            "liveness must ask about exactly the requested pid"
        );

        facts.asked.borrow_mut().clear();
        assert_eq!(
            process_created_at_with(&facts, 4242),
            Some(SystemTime::UNIX_EPOCH)
        );
        assert_eq!(facts.asked.borrow().as_slice(), &[(4242, "created_at")]);

        let other = CountingFacts {
            name: Some("notepad"),
            ..CountingFacts::default()
        };
        assert!(!qemu_process_is_alive_with(&other, 4242));
        assert_eq!(
            other.asked.borrow().len(),
            1,
            "a name mismatch still costs one query"
        );

        let gone = CountingFacts::default();
        assert!(!qemu_process_is_alive_with(&gone, 4242));
        assert_eq!(
            gone.asked.borrow().len(),
            1,
            "a missing process answers after one query"
        );
        assert_eq!(process_created_at_with(&gone, 4242), None);
    }

    /// Burns CPU on this thread until `span` elapses, so a CPU delta taken
    /// across it is provably non-zero.
    fn burn_cpu(span: Duration) {
        let deadline = Instant::now() + span;
        let mut value = 0u64;
        while Instant::now() < deadline {
            value = std::hint::black_box(value)
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
        }
        std::hint::black_box(value);
    }

    /// A `System` that survives between samples computes a real delta: the
    /// second sample spans an interval in which this thread burned CPU. A
    /// fresh `System` per sample could never report it (its counters start
    /// at zero every time).
    #[test]
    fn a_persistent_system_yields_a_real_cpu_delta_across_two_samples() {
        let mut sampler = HostSampler::new().expect("host sampler");
        let root = std::env::temp_dir();
        let first = sampler.sample(&root, 0);
        // Longer than sysinfo's minimum update interval, with work in between.
        burn_cpu(Duration::from_millis(300));
        let second = sampler.sample(&root, 0);
        assert!(
            sampler.system.global_cpu_usage() > 0.0,
            "a persistent System must report the busy interval, got {} ({first:?} -> {second:?})",
            sampler.system.global_cpu_usage()
        );
        assert_eq!(second.total_memory_mib, first.total_memory_mib);
    }

    /// After a long hidden gap the delta would average the whole gap: the
    /// sample re-baselines the counters and reports the last known value,
    /// and the following sample is a real short interval again.
    #[test]
    fn a_long_gap_reports_the_previous_cpu_value_instead_of_the_gap_average() {
        let mut sampler = HostSampler::new().expect("host sampler");
        let root = std::env::temp_dir();
        let _ = sampler.sample(&root, 0);
        burn_cpu(Duration::from_millis(300));
        // Pretend the dashboard stayed hidden far longer than the limit.
        sampler.last_cpu_refresh =
            Some(Instant::now() - MAX_CPU_SAMPLE_GAP - Duration::from_secs(5));
        // 123 is outside the meter's 0..=100 range: a computed average
        // can never equal it, so the equality below proves the stored
        // value was reported, not a gap-wide delta.
        sampler.last_cpu_percent = 123;
        let after_gap = sampler.sample(&root, 0);
        assert_eq!(
            after_gap.cpu_usage_percent, 123,
            "the gap-wide average must not leak into the meter"
        );
        burn_cpu(Duration::from_millis(300));
        let next = sampler.sample(&root, 0);
        assert!(
            next.cpu_usage_percent > 0,
            "the next sample is a short-interval delta, got {}",
            next.cpu_usage_percent
        );
    }

    /// The VM sample keeps one `System` across polls: `sysinfo` turns
    /// consecutive refreshes into a process CPU delta, so a per-poll
    /// `System` would report 0 forever. The topology is initialized too,
    /// because process CPU is scaled by the known CPU count.
    #[test]
    fn the_vm_sampler_reuses_one_cpu_aware_system() {
        let first = vm_sampler().expect("vm sampler");
        let second = vm_sampler().expect("vm sampler");
        assert!(
            std::ptr::eq(first, second),
            "one System is reused across polls"
        );
        let sampler = crate::proc::lock_unpoisoned(first);
        assert!(
            !sampler.system.cpus().is_empty(),
            "the CPU topology is initialized before the first process refresh"
        );
    }

    /// The persistent `System` reports a real process CPU delta: the second
    /// refresh spans an interval in which this thread burned CPU, where a
    /// fresh `System` per poll would report 0.
    #[test]
    fn a_persistent_vm_system_reports_a_real_process_cpu_delta() {
        let mut system =
            System::new_with_specifics(RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing()))
                .expect("system");
        let pid = Pid::from_u32(std::process::id());
        let refresh = |system: &mut System| {
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_cpu().without_tasks(),
            );
        };
        refresh(&mut system);
        // sysinfo ignores intervals shorter than its minimum update interval,
        // and a loaded CI runner can stretch one interval unpredictably, so
        // try a few spaced burn/refresh rounds instead of exactly one.
        let mut usage = 0.0;
        for _ in 0..5 {
            burn_cpu(Duration::from_millis(300));
            std::thread::sleep(Duration::from_millis(250));
            refresh(&mut system);
            usage = system.process(pid).expect("own process").cpu_usage();
            if usage > 0.0 {
                break;
            }
        }
        assert!(
            usage > 0.0,
            "a persistent System must report the busy interval, got {usage}"
        );
    }

    /// A cached volume that stops refreshing is dropped, not served from
    /// cache until the TTL: the next query re-enumerates.
    #[test]
    fn forgetting_disks_forces_reenumeration() {
        let mut sampler = HostSampler::new().expect("host sampler");
        sampler.refresh_disks_if_stale();
        assert!(sampler.disks.is_some(), "the host lists disks");
        sampler.forget_disks();
        assert!(sampler.disks.is_none());
        assert!(sampler.volumes.is_empty());
        assert!(
            sampler.disks_refreshed.is_none(),
            "the next query re-enumerates immediately"
        );
        assert!(sampler.volume_at(&std::env::temp_dir()).is_some());
    }

    /// The denied-handle fallback names a process from a toolhelp snapshot,
    /// without ever opening it: this test process is found, an impossible
    /// pid is not.
    #[cfg(windows)]
    #[test]
    fn toolhelp_fallback_names_a_live_process_without_opening_it() {
        let expected = std::env::current_exe().ok().and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        assert!(expected.is_some(), "the test binary has a file name");
        assert_eq!(toolhelp_process_name(std::process::id()), expected);
        assert_eq!(toolhelp_process_name(u32::MAX), None);
    }

    /// Measurement only, no timing assertions: with `--nocapture` it prints
    /// the one-shot shapes this module replaced against the persistent ones.
    /// Run: `cargo test -p reims-platform --lib ab_measure -- --nocapture`.
    #[test]
    fn ab_measure_one_shot_against_persistent() {
        const N: usize = 5;
        let root = std::env::temp_dir();

        let started = Instant::now();
        for _ in 0..N {
            let mut system = System::new_all().expect("one-shot system");
            system.refresh_cpu_usage();
            let _ = Disks::new_with_refreshed_list();
            let _ = root.canonicalize();
            std::hint::black_box(system.total_memory());
        }
        let one_shot = started.elapsed();

        let mut sampler = HostSampler::new().expect("persistent sampler");
        sampler.sample(&root, 0);
        let started = Instant::now();
        for _ in 0..N {
            std::hint::black_box(sampler.sample(&root, 0));
        }
        let persistent = started.elapsed();

        let pid = std::process::id();
        let started = Instant::now();
        for _ in 0..N {
            let mut system = System::new().expect("snapshot system");
            system.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
            std::hint::black_box(system.process(Pid::from_u32(pid)).is_some());
        }
        let snapshot = started.elapsed();

        let started = Instant::now();
        for _ in 0..N {
            std::hint::black_box(process_name(pid));
        }
        let direct = started.elapsed();

        println!("host sample x{N}: one-shot {one_shot:?} vs persistent {persistent:?}");
        println!("pid lookup x{N}: table snapshot {snapshot:?} vs direct {direct:?}");
    }
}
