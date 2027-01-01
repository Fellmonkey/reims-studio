//! Linux host facts: `/proc`, `/sys`, mount table and `xrandr` probes used
//! when the Windows PowerShell batch is not available.

use std::path::Path;

use reims_core::prelude::CpuVendor;

use super::run;

pub(super) fn filesystem(root: &Path) -> String {
    reims_platform::mounts::filesystem_at(root).unwrap_or_else(|| String::from("unknown"))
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

/// Parses the `udmabuf` `list_limit` sysfs parameter. Non-numeric or empty
/// text stays unknown rather than becoming a guessed zero.
pub(super) fn parse_udmabuf_list_limit(text: &str) -> Option<u64> {
    text.trim().parse::<u64>().ok()
}

/// Reads `/sys/module/udmabuf/parameters/list_limit`; `None` when the module
/// is not loaded or the parameter cannot be read.
pub(super) fn linux_udmabuf_list_limit() -> Option<u64> {
    let text = std::fs::read_to_string(super::UDMABUF_LIST_LIMIT_FILE).ok()?;
    parse_udmabuf_list_limit(&text)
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

/// Fixed FHS library dirs searched after `LD_LIBRARY_PATH`: Debian/Ubuntu
/// keep the xkbcommon libraries under `lib/<triplet>/`, Fedora/RHEL use
/// `lib64` and Arch the merged `/usr/lib`.
const FHS_XKBCOMMON_DIRS: [&str; 7] = [
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/lib/x86_64-linux-gnu",
    "/lib/aarch64-linux-gnu",
    "/usr/lib64",
    "/usr/lib",
    "/lib",
];

/// Candidate dirs for [`linux_xkbcommon_x11_present`]: the FHS dirs plus every
/// non-empty `LD_LIBRARY_PATH` entry. The dynamic loader searches
/// `LD_LIBRARY_PATH` before the cache, so the bundled AppImage runtime and the
/// NixOS wrapper (which point it at a store/bundle lib dir) resolve
/// `libxkbcommon-x11.so.0` there even though no `/usr/lib` file exists.
fn xkbcommon_x11_search_dirs(ld_library_path: Option<&std::ffi::OsStr>) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = FHS_XKBCOMMON_DIRS
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
    if let Some(value) = ld_library_path {
        dirs.extend(std::env::split_paths(value).filter(|entry| !entry.as_os_str().is_empty()));
    }
    dirs
}

/// Whether `libxkbcommon-x11.so.0` is installed where the dynamic loader
/// finds it, including dirs from `LD_LIBRARY_PATH` (AppImage bundle, NixOS
/// wrapper).
pub(super) fn linux_xkbcommon_x11_present() -> bool {
    let dirs = xkbcommon_x11_search_dirs(std::env::var_os("LD_LIBRARY_PATH").as_deref());
    let refs: Vec<&Path> = dirs.iter().map(std::path::PathBuf::as_path).collect();
    xkbcommon_x11_present_in(&refs)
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

/// Parses the `current W x H` marker from `xrandr --query` output: lines
/// without the marker and unparsable `current` lines are skipped, so a
/// leading banner or a garbage line cannot hide a later valid marker.
fn parse_xrandr_current(output: &str) -> Option<(u32, u32)> {
    for line in output.lines() {
        let Some(rest) = line.split("current").nth(1) else {
            continue;
        };
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let (Ok(width), Ok(height)) = (
            parts[0].parse::<u32>(),
            parts[2].trim_end_matches(',').parse::<u32>(),
        ) else {
            continue;
        };
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::host_facts::linux::parse_cpu_counts;
    use crate::host_facts::linux::parse_cpu_flags;
    use crate::host_facts::linux::parse_ignore_msrs;
    use crate::host_facts::linux::parse_udmabuf_list_limit;
    use crate::host_facts::linux::parse_xdpyinfo_depth;
    use crate::host_facts::linux::parse_xrandr_current;
    use reims_core::prelude::CpuVendor;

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
    fn xrandr_current_line_parses_resolution() {
        let sample = "Screen 0: minimum 320 x 200, current 2560 x 1440, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(sample), Some((2560, 1440)));
        let trailing_comma =
            "Screen 0: minimum 320 x 200, current 1920 x 1080, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(trailing_comma), Some((1920, 1080)));
        assert_eq!(parse_xrandr_current("no current line here"), None);
        assert_eq!(parse_xrandr_current("current garbage x y"), None);
        assert_eq!(parse_xrandr_current(""), None);

        // A banner or garbage line before the valid marker must not abort
        // the scan: xrandr output starts with non-marker lines by design.
        let after_banner = "\
            Monitors: 2\n\
            Screen 0: minimum 320 x 200, current 2560 x 1440, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(after_banner), Some((2560, 1440)));
        let after_garbage = "\
            current not-a-number x nope\n\
            Screen 0: minimum 320 x 200, current 1920 x 1080, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(after_garbage), Some((1920, 1080)));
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
    fn udmabuf_list_limit_parses_integers_and_rejects_garbage() {
        assert_eq!(parse_udmabuf_list_limit("64\n"), Some(64));
        assert_eq!(parse_udmabuf_list_limit(" 32768 "), Some(32_768));
        assert_eq!(parse_udmabuf_list_limit("0"), Some(0));
        for text in ["", " \n", "garbage", "-1", "1.5", "32768 64"] {
            assert_eq!(parse_udmabuf_list_limit(text), None, "{text:?}");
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

    #[test]
    fn xkbcommon_x11_probe_finds_a_bundled_library_via_ld_library_path() {
        use crate::host_facts::linux::{
            XKBCOMMON_X11_SONAME, xkbcommon_x11_present_in, xkbcommon_x11_search_dirs,
        };

        let bundled = tempfile::tempdir().expect("bundle dir");
        std::fs::write(bundled.path().join(XKBCOMMON_X11_SONAME), b"").expect("bundled lib");
        let joined = std::env::join_paths([bundled.path()]).expect("join path");
        let dirs = xkbcommon_x11_search_dirs(Some(joined.as_os_str()));
        let refs: Vec<&std::path::Path> = dirs.iter().map(std::path::PathBuf::as_path).collect();
        assert!(xkbcommon_x11_present_in(&refs));
        // Empty entries from a stray trailing separator are ignored.
        let empty_entries = xkbcommon_x11_search_dirs(Some(std::ffi::OsStr::new("")));
        assert_eq!(empty_entries.len(), super::FHS_XKBCOMMON_DIRS.len());
    }
}
