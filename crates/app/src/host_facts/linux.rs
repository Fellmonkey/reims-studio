//! Linux host facts: `/proc`, `/sys`, mount table and `xrandr` probes used
//! when the Windows PowerShell batch is not available.

use std::path::{Path, PathBuf};

use reims_core::prelude::CpuVendor;

use super::run;

pub(super) fn filesystem(root: &Path) -> String {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return String::from("unknown");
    };
    let target = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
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
    if info.contains("GenuineIntel") {
        CpuVendor::Intel
    } else {
        CpuVendor::Amd
    }
}

/// Counts logical processors and physical cores from `/proc/cpuinfo`.
///
/// Physical cores are the distinct `physical id` values; when the field is
/// absent (some virtualized and ARM hosts) the physical count falls back to
/// the logical count so the recommendation stays conservative.
pub(super) fn linux_cpu_counts() -> (usize, usize) {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut logical = 0usize;
    let mut physical = std::collections::BTreeSet::new();
    for line in info.lines() {
        let line = line.trim();
        if line.starts_with("processor") {
            logical += 1;
        } else if let Some(value) = line.strip_prefix("physical id")
            && let Some(value) = value.split(':').nth(1)
        {
            physical.insert(value.trim().to_owned());
        }
    }
    if physical.is_empty() {
        (logical, logical)
    } else {
        (logical, physical.len())
    }
}

/// Reads the current desktop resolution from `xrandr --query`, when the tool
/// is installed. Missing output means the resolution stays unknown and the
/// Configure step falls back to its 1920x1080 recommendation.
pub(super) fn linux_screen_resolution() -> Option<(u32, u32)> {
    let output = run("xrandr", &["--query"])?;
    parse_xrandr_current(&output)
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
    use crate::host_facts::linux::parse_mounts;
    use crate::host_facts::linux::parse_xrandr_current;
    use std::path::Path;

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
}
