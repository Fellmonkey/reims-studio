//! Linux host facts: `/proc`, `/sys`, mount table and `xrandr` probes used
//! when the Windows PowerShell batch is not available.

use std::path::{Path, PathBuf};

use reims_core::prelude::CpuVendor;

use super::run;

pub(super) fn filesystem(root: &Path) -> String {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return String::from("unknown");
    };
    let target = crate::fsutil::canonical_or_self(root);
    parse_mounts(&mounts, &target)
}

/// Returns the kind of the longest mount that contains `target`.
fn parse_mounts(mounts: &str, target: &Path) -> String {
    let best = mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _device = fields.next()?;
            let mount = fields.next()?;
            let kind = fields.next()?;
            let path = PathBuf::from(mount.replace("\\040", " "));
            target.starts_with(&path).then(|| (path, kind.to_owned()))
        })
        .max_by_key(|(path, _)| path.components().count());
    best.map_or_else(|| String::from("unknown"), |(_, kind)| kind)
}

pub(super) fn cpu_vendor_from_proc() -> CpuVendor {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    cpu_vendor_from_cpuinfo(&info)
}

/// Vendor from `/proc/cpuinfo` text: `GenuineIntel` means Intel, anything
/// else (including unreadable text) keeps the AMD assumption, as before.
fn cpu_vendor_from_cpuinfo(info: &str) -> CpuVendor {
    if info.contains("GenuineIntel") {
        CpuVendor::Intel
    } else {
        CpuVendor::Amd
    }
}

/// One `processor` block of `/proc/cpuinfo`, reduced to the fields the
/// physical-core count needs.
#[derive(Default)]
struct CpuEntry {
    physical_id: Option<String>,
    core_id: Option<String>,
    cpu_cores: Option<usize>,
}

/// Counts logical processors and physical cores from `/proc/cpuinfo` text.
///
/// Physical cores are the distinct `(physical id, core id)` pairs: counting
/// sockets alone reports 1 on every single-socket desktop, while counting
/// processors alone counts hyperthreads. This mirrors the Windows meaning
/// (`NumberOfOfCores` is physical cores, not logical threads) summed over
/// sockets. When `core id` is absent (some virtualized and ARM hosts) the
/// count falls back to the `cpu cores` field — per-socket values summed
/// over distinct physical ids, or the single repeated value when no socket
/// id is known — and finally to the logical count.
fn parse_cpu_counts(info: &str) -> (usize, usize) {
    let mut entries: Vec<CpuEntry> = Vec::new();
    for line in info.lines() {
        let Some((field, value)) = line.trim().split_once(':') else {
            continue;
        };
        let value = value.trim();
        match field.trim() {
            "processor" => entries.push(CpuEntry::default()),
            "physical id" => {
                if let Some(entry) = entries.last_mut() {
                    entry.physical_id = Some(value.to_owned());
                }
            }
            "core id" => {
                if let Some(entry) = entries.last_mut() {
                    entry.core_id = Some(value.to_owned());
                }
            }
            "cpu cores" => {
                if let Some(entry) = entries.last_mut() {
                    entry.cpu_cores = value.parse::<usize>().ok();
                }
            }
            _ => {}
        }
    }
    let logical = entries.len();
    if logical == 0 {
        return (0, 0);
    }
    let pairs: std::collections::BTreeSet<(&str, &str)> = entries
        .iter()
        .filter_map(|entry| {
            let physical_id = entry.physical_id.as_deref()?;
            let core_id = entry.core_id.as_deref()?;
            Some((physical_id, core_id))
        })
        .collect();
    if !pairs.is_empty() {
        return (logical, pairs.len());
    }
    if entries.iter().any(|entry| entry.cpu_cores.is_some()) {
        // `cpu cores` repeats on every thread of a socket, so take the max
        // per socket and sum sockets; without socket ids the repeated
        // value is the one socket's core count, not a sum over threads.
        let mut per_socket: std::collections::BTreeMap<Option<String>, usize> =
            std::collections::BTreeMap::new();
        for entry in &entries {
            let cores = entry.cpu_cores.unwrap_or(0);
            let slot = per_socket.entry(entry.physical_id.clone()).or_insert(0);
            *slot = (*slot).max(cores);
        }
        let has_socket_id = per_socket.keys().any(Option::is_some);
        let physical = if has_socket_id {
            per_socket
                .iter()
                .filter(|(id, _)| id.is_some())
                .map(|(_, cores)| *cores)
                .sum()
        } else {
            per_socket.values().copied().max().unwrap_or(0)
        };
        if physical > 0 {
            return (logical, physical);
        }
    }
    (logical, logical)
}

/// Counts logical processors and physical cores from `/proc/cpuinfo`.
pub(super) fn linux_cpu_counts() -> (usize, usize) {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    parse_cpu_counts(&info)
}

/// Firmware virtualization from `/proc/cpuinfo` flags: `Some(true)` when a
/// `flags` line carries `vmx` (Intel) or `svm` (AMD), `Some(false)` when a
/// flags line was read but carries neither, and `None` when the text has no
/// flags line at all (ARM `Features`, unreadable or empty text) so callers
/// report "unknown" instead of guessing.
pub(super) fn parse_cpu_flags(info: &str) -> Option<bool> {
    let mut seen_flags = false;
    let mut enabled = false;
    for line in info.lines() {
        let Some((field, value)) = line.trim().split_once(':') else {
            continue;
        };
        if field.trim() != "flags" {
            continue;
        }
        seen_flags = true;
        if value
            .split_whitespace()
            .any(|flag| flag == "vmx" || flag == "svm")
        {
            enabled = true;
        }
    }
    seen_flags.then_some(enabled)
}

/// Reads `/proc/cpuinfo` and answers firmware virtualization from its
/// flags; `None` when the file cannot be read (see [`parse_cpu_flags`]).
/// This is the firmware capability, kept separate from whether this user
/// may open `/dev/kvm` (permission/group membership).
pub(super) fn linux_virtualization_enabled() -> Option<bool> {
    let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    parse_cpu_flags(&info)
}

/// Parses the `kvm.ignore_msrs` sysfs parameter. The kernel renders a
/// boolean module parameter as `Y`/`N`; `1`/`0` are accepted too, and
/// anything else (empty, garbage) stays unknown rather than guessed.
pub(super) fn parse_ignore_msrs(text: &str) -> Option<bool> {
    match text.trim() {
        "Y" | "y" | "1" => Some(true),
        "N" | "n" | "0" => Some(false),
        _ => None,
    }
}

/// Reads `/sys/module/kvm/parameters/ignore_msrs`; `None` when the kvm
/// module is not loaded or the parameter cannot be read.
pub(super) fn linux_kvm_ignore_msrs() -> Option<bool> {
    let text = std::fs::read_to_string(super::KVM_IGNORE_MSRS_FILE).ok()?;
    parse_ignore_msrs(&text)
}

/// The soname winit's `xkbcommon-dl` dlopens during GUI initialisation.
/// The exact `.so.0` name matters: the base `libxkbcommon.so.0` does not
/// satisfy it, and on a clean Xubuntu 24.04 the `-x11` package is absent by
/// default, so the GUI panics (`Library libxkbcommon-x11.so could not be
/// loaded`) before any window opens.
pub(super) const XKBCOMMON_X11_SONAME: &str = "libxkbcommon-x11.so.0";

/// Whether the soname exists as a file in any of `dirs`. Pure over the
/// directory list so the candidate search is table-tested without touching
/// the host's library directories. `is_file` follows symlinks (the `.so.0`
/// entry is normally a symlink to the versioned library) and rejects a
/// directory that happens to carry the soname.
fn xkbcommon_x11_present_in(dirs: &[&Path]) -> bool {
    dirs.iter()
        .any(|dir| dir.join(XKBCOMMON_X11_SONAME).is_file())
}

/// Whether `libxkbcommon-x11.so.0` is installed where the dynamic loader
/// finds it. File existence over the multiarch library dirs, the same
/// style as the Vulkan loader probe (`host_facts::vulkan`): Debian/Ubuntu
/// put the library in `lib/<triplet>/`, which dlopen finds but a bare
/// `/usr/lib` check misses; Fedora/RHEL use `lib64`, Arch the merged
/// `/usr/lib`.
pub(super) fn linux_xkbcommon_x11_present() -> bool {
    xkbcommon_x11_present_in(&[
        Path::new("/usr/lib/x86_64-linux-gnu"),
        Path::new("/usr/lib/aarch64-linux-gnu"),
        Path::new("/lib/x86_64-linux-gnu"),
        Path::new("/lib/aarch64-linux-gnu"),
        Path::new("/usr/lib64"),
        Path::new("/usr/lib"),
        Path::new("/lib"),
    ])
}

/// Reads the current desktop resolution on Linux.
///
/// The platform monitor enumeration comes first: on Wayland `xrandr` has
/// nothing to say, but the enumeration still knows the primary display
/// (via xrandr under X11, or the DRM sysfs tree otherwise). The existing
/// `xrandr --query` parse is the fallback; missing output from both means
/// the resolution stays unknown and the Configure step falls back to its
/// 1920x1080 recommendation.
pub(super) fn linux_screen_resolution() -> Option<(u32, u32)> {
    if let Some(resolution) =
        super::primary_monitor_resolution(&reims_platform::enumerate_monitors())
    {
        return Some(resolution);
    }
    let output = run("xrandr", &["--query"])?;
    parse_xrandr_current(&output)
}

/// Reads the root window's color depth from `xdpyinfo`, but only when a
/// `DISPLAY` is set (an X11 session to ask); otherwise the depth stays
/// unknown instead of being invented.
pub(super) fn linux_color_depth() -> Option<u32> {
    std::env::var_os("DISPLAY")?;
    let output = run("xdpyinfo", &[])?;
    parse_xdpyinfo_depth(&output)
}

/// Parses "<n> bits per color plane" after `depth of root window:` in
/// `xdpyinfo` output. Depths outside the plausible display range
/// (8..=48 bits per pixel) stay unknown.
fn parse_xdpyinfo_depth(output: &str) -> Option<u32> {
    for line in output.lines() {
        let Some(rest) = line.split("depth of root window:").nth(1) else {
            continue;
        };
        let depth = rest.split_whitespace().next()?.parse::<u32>().ok()?;
        return (8..=48).contains(&depth).then_some(depth);
    }
    None
}

/// Parses the `current W x H` marker from `xrandr --query` output.
fn parse_xrandr_current(output: &str) -> Option<(u32, u32)> {
    for line in output.lines() {
        let rest = line.split("current").nth(1)?;
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() >= 3 {
            let width = parts[0].parse::<u32>().ok()?;
            let height = parts[2].trim_end_matches(',').parse::<u32>().ok()?;
            if width > 0 && height > 0 {
                return Some((width, height));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::host_facts::linux::parse_cpu_counts;
    use crate::host_facts::linux::parse_cpu_flags;
    use crate::host_facts::linux::parse_ignore_msrs;
    use crate::host_facts::linux::parse_mounts;
    use crate::host_facts::linux::parse_xdpyinfo_depth;
    use crate::host_facts::linux::parse_xrandr_current;
    use reims_core::prelude::CpuVendor;
    use std::path::Path;

    /// Builds `/proc/cpuinfo`-shaped text: `sockets` physical ids, each with
    /// `cores` distinct core ids, each core carrying `threads` processors
    /// (hyperthread siblings repeat the same `(physical id, core id)`).
    fn cpuinfo(sockets: usize, cores: usize, threads: usize, with_core_id: bool) -> String {
        let mut text = String::new();
        let mut processor = 0usize;
        for socket in 0..sockets {
            for core in 0..cores {
                for _thread in 0..threads {
                    text.push_str(&format!("processor\t: {processor}\n"));
                    text.push_str(&format!("physical id\t: {socket}\n"));
                    if with_core_id {
                        text.push_str(&format!("core id\t\t: {core}\n"));
                    }
                    text.push_str(&format!("cpu cores\t: {cores}\n"));
                    text.push_str(&format!("siblings\t: {}\n", cores * threads));
                    text.push('\n');
                    processor += 1;
                }
            }
        }
        text
    }

    #[test]
    fn filesystem_picks_the_longest_mount() {
        let mounts = "\
/dev/sda1 / ext4 rw 0 0
/dev/sdb1 /home btrfs rw 0 0
/dev/sdc1 /home/user/My\\040Folder xfs rw 0 0
tmpfs /run tmpfs rw 0 0
";
        assert_eq!(
            parse_mounts(mounts, Path::new("/home/user/My Folder/portable")),
            "xfs"
        );
        assert_eq!(parse_mounts(mounts, Path::new("/home/other")), "btrfs");
        assert_eq!(parse_mounts(mounts, Path::new("/")), "ext4");
        assert_eq!(parse_mounts(mounts, Path::new("/srv/data")), "ext4");
        assert_eq!(
            parse_mounts(mounts, Path::new("/home/user/My FolderX")),
            "btrfs"
        );
        assert_eq!(parse_mounts(mounts, Path::new("/home/user2/x")), "btrfs");
        assert_eq!(parse_mounts("", Path::new("/")), "unknown");
        assert_eq!(
            parse_mounts("garbage\n/dev/sda1\n", Path::new("/")),
            "unknown"
        );
    }
    #[test]
    fn xrandr_current_line_parses_resolution() {
        let sample = "Screen 0: minimum 320 x 200, current 2560 x 1440, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(sample), Some((2560, 1440)));
        let trailing_comma =
            "Screen 0: minimum 320 x 200, current 1920 x 1080, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(trailing_comma), Some((1920, 1080)));
        assert_eq!(parse_xrandr_current("no current line here"), None);
        assert_eq!(parse_xrandr_current("current garbage x y"), None);
        assert_eq!(parse_xrandr_current(""), None);
    }

    #[test]
    fn xdpyinfo_root_window_depth_parses_and_rejects_garbage() {
        let typical = "\
screen #0:
  dimensions:    2560x1440 pixels (677x381 millimeters)
  depths (2):    24, 32
  depth of root window:    24 bits per color plane
";
        assert_eq!(parse_xdpyinfo_depth(typical), Some(24));
        assert_eq!(
            parse_xdpyinfo_depth("  depth of root window:    32 bits per color plane\n"),
            Some(32)
        );
        // Boundaries of the plausible range are accepted.
        assert_eq!(
            parse_xdpyinfo_depth("depth of root window: 8 bits per color plane"),
            Some(8)
        );
        assert_eq!(
            parse_xdpyinfo_depth("depth of root window: 48 bits per color plane"),
            Some(48)
        );
        // Garbage, empty, missing line and out-of-range depths stay unknown.
        assert_eq!(parse_xdpyinfo_depth("garbage\nno marker here\n"), None);
        assert_eq!(parse_xdpyinfo_depth(""), None);
        assert_eq!(
            parse_xdpyinfo_depth("depth of root window: soon bits per color plane"),
            None
        );
        assert_eq!(
            parse_xdpyinfo_depth("depth of root window: 0 bits per color plane"),
            None
        );
        assert_eq!(
            parse_xdpyinfo_depth("depth of root window: 7 bits per color plane"),
            None
        );
        assert_eq!(
            parse_xdpyinfo_depth("depth of root window: 49 bits per color plane"),
            None
        );
        assert_eq!(
            parse_xdpyinfo_depth("depth of root window: 999 bits per color plane"),
            None
        );
    }

    #[test]
    fn cpu_counts_use_distinct_physical_cores_not_sockets_or_threads() {
        // 2 sockets x 4 cores, hyperthreaded: 16 logical, 8 physical.
        assert_eq!(parse_cpu_counts(&cpuinfo(2, 4, 2, true)), (16, 8));
        // Single socket must not collapse to the old socket count of 1.
        assert_eq!(parse_cpu_counts(&cpuinfo(1, 4, 2, true)), (8, 4));
        // Without hyperthreading logical and physical agree.
        assert_eq!(parse_cpu_counts(&cpuinfo(2, 4, 1, true)), (8, 8));
    }

    #[test]
    fn cpu_counts_fall_back_to_cpu_cores_without_core_id() {
        // No core-id pairs: per-socket `cpu cores` (4) summed over 2 sockets.
        assert_eq!(parse_cpu_counts(&cpuinfo(2, 4, 2, false)), (16, 8));
        // No socket ids at all: the repeated `cpu cores` value is one
        // socket's count, not a sum over every thread.
        let no_socket = cpuinfo(1, 6, 2, false).replace("physical id\t: 0\n", "");
        assert_eq!(parse_cpu_counts(&no_socket), (12, 6));
        // Neither core id nor cpu cores (ARM-style text): logical fallback.
        let bare = "processor\t: 0\n\nprocessor\t: 1\n";
        assert_eq!(parse_cpu_counts(bare), (2, 2));
        assert_eq!(parse_cpu_counts(""), (0, 0));
    }

    #[test]
    fn cpu_vendor_reads_the_cpuinfo_vendor_string() {
        assert_eq!(
            crate::host_facts::linux::cpu_vendor_from_cpuinfo("vendor_id\t: GenuineIntel\n"),
            CpuVendor::Intel
        );
        assert_eq!(
            crate::host_facts::linux::cpu_vendor_from_cpuinfo("vendor_id\t: AuthenticAMD\n"),
            CpuVendor::Amd
        );
        assert_eq!(
            crate::host_facts::linux::cpu_vendor_from_cpuinfo(""),
            CpuVendor::Amd
        );
        assert_eq!(
            crate::host_facts::linux::cpu_vendor_from_cpuinfo("garbage\n"),
            CpuVendor::Amd
        );
    }

    #[test]
    fn cpu_flags_report_vmx_svm_readable_absent_and_unreadable_text() {
        assert_eq!(
            parse_cpu_flags("flags\t\t: fpu vme vmx ept\n"),
            Some(true),
            "vmx flag means firmware virtualization is available"
        );
        assert_eq!(
            parse_cpu_flags("flags\t\t: fpu svm lax\n"),
            Some(true),
            "svm flag means firmware virtualization is available"
        );
        assert_eq!(
            parse_cpu_flags("flags\t\t: fpu vme de pse\n"),
            Some(false),
            "a readable flags line without vmx/svm is Some(false)"
        );
        // A later processor block can carry the flag even if the first cannot.
        assert_eq!(
            parse_cpu_flags("flags\t\t: fpu\nflags\t\t: fpu vmx\n"),
            Some(true)
        );
        // No flags line (ARM Features, or empty/unreadable text fed through
        // the caller) stays unknown.
        assert_eq!(parse_cpu_flags("Features\t: fp asimd\n"), None);
        assert_eq!(parse_cpu_flags(""), None);
        assert_eq!(parse_cpu_flags("processor\t: 0\n"), None);
    }

    #[test]
    fn ignore_msrs_parses_kernel_bool_spellings_and_rejects_the_rest() {
        for text in ["Y", "y", "1", "Y\n", " 1 \n"] {
            assert_eq!(parse_ignore_msrs(text), Some(true), "{text:?}");
        }
        for text in ["N", "n", "0", "N\n", " 0\n"] {
            assert_eq!(parse_ignore_msrs(text), Some(false), "{text:?}");
        }
        // Only the exact kernel spellings count: empty input, words and
        // other digits stay unknown instead of becoming a guess.
        for text in ["", " \n", "garbage", "yes", "no", "2", "Y N"] {
            assert_eq!(parse_ignore_msrs(text), None, "{text:?}");
        }
    }

    #[test]
    fn xkbcommon_x11_probe_searches_candidate_dirs_for_the_exact_soname() {
        use crate::host_facts::linux::XKBCOMMON_X11_SONAME;
        use crate::host_facts::linux::xkbcommon_x11_present_in;

        // No candidate dirs at all: absent, not a guess.
        assert!(!xkbcommon_x11_present_in(&[]));

        let present = tempfile::tempdir().expect("present dir");
        let absent = tempfile::tempdir().expect("absent dir");
        // A later candidate still counts, an earlier empty one does not veto.
        assert!(!xkbcommon_x11_present_in(&[absent.path()]));
        assert!(!xkbcommon_x11_present_in(&[absent.path(), present.path()]));

        // The base library without the `-x11` suffix is not the soname
        // xkbcommon-dl loads.
        std::fs::write(present.path().join("libxkbcommon.so.0"), b"").expect("base lib");
        assert!(!xkbcommon_x11_present_in(&[present.path()]));

        std::fs::write(present.path().join(XKBCOMMON_X11_SONAME), b"").expect("x11 lib");
        assert!(xkbcommon_x11_present_in(&[present.path()]));
        assert!(xkbcommon_x11_present_in(&[absent.path(), present.path()]));

        // A directory carrying the soname is not a loadable library file.
        let dir_only = tempfile::tempdir().expect("dir-only dir");
        std::fs::create_dir(dir_only.path().join(XKBCOMMON_X11_SONAME)).expect("soname dir");
        assert!(!xkbcommon_x11_present_in(&[dir_only.path()]));
    }
}
