//! Filesystem-kind probes: the kind at a path.
//!
//! Linux reads `/proc/mounts`; Windows asks the volume directly via
//! `GetVolumeInformationW`. One implementation serves both callers
//! that used to duplicate it: the Doctor's
//! `host_facts::linux::filesystem` (which reports `"unknown"` when
//! nothing matches) and the data-migration probe
//! (`datamigrate::plan::probe_fs_name_at`, which reports `None` for
//! the same outcome). [`parse_mounts`] is pure over the table text so
//! the longest-prefix rule is tested on every host; [`filesystem_at`]
//! does the live read (mount table on Linux, volume API on Windows,
//! `None` on hosts with neither, e.g. macOS).

use std::path::{Path, PathBuf};

/// Decodes the octal escapes `/proc/mounts` (and `/proc/swaps`, `/etc/fstab`)
/// use in place of whitespace and backslash: `\040` space, `\011` tab,
/// `\012` newline, `\134` backslash. Any other `\` sequence is kept
/// literally, matching the kernel's own spelling.
#[must_use]
pub fn unescape_mount_field(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut rest = field;
    while let Some(index) = rest.find('\\') {
        out.push_str(&rest[..index]);
        let tail = &rest[index..];
        let decoded = match tail.get(..4) {
            Some("\\040") => Some(' '),
            Some("\\011") => Some('\t'),
            Some("\\012") => Some('\n'),
            Some("\\134") => Some('\\'),
            _ => None,
        };
        match decoded {
            Some(ch) => {
                out.push(ch);
                rest = &tail[4..];
            }
            None => {
                out.push('\\');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The kind (`ext4`, `btrfs`, …) of the longest mount in `mounts` that
/// contains `target`, or `"unknown"` when no mount contains it.
/// Escaped mount points are decoded (see [`unescape_mount_field`]), and
/// ties between equally long mount points resolve to the later line
/// (the table's own stacking order).
#[must_use]
pub fn parse_mounts(mounts: &str, target: &Path) -> String {
    let best = mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _device = fields.next()?;
            let mount = fields.next()?;
            let kind = fields.next()?;
            let path = PathBuf::from(unescape_mount_field(mount));
            target.starts_with(&path).then(|| (path, kind.to_owned()))
        })
        .max_by_key(|(path, _)| path.components().count());
    best.map_or_else(|| String::from("unknown"), |(_, kind)| kind)
}

/// The source device of the `/` mount in a `/proc/mounts` table (the
/// last `/` line wins, matching mount stacking), or `None` when the
/// table holds no root mount. Lines are read the same way as
/// [`parse_mounts`]: whitespace fields, source first, target second,
/// with the table's octal escapes decoded.
#[must_use]
pub fn root_source(mounts: &str) -> Option<String> {
    let mut source = None;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        if let (Some(device), Some(target)) = (fields.next(), fields.next())
            && unescape_mount_field(target) == "/"
        {
            source = Some(unescape_mount_field(device));
        }
    }
    source
}

/// The filesystem kind at `path` from the live host tables:
/// `Some(kind)` for the longest containing mount (Linux) or the
/// volume holding `path` (Windows), `None` when the table/API cannot
/// answer or no mount contains the path. On Linux `path` is
/// canonicalized when possible so a symlinked spelling still lands
/// on the mount that holds the real directory; callers that already
/// canonicalize are unaffected. Labels keep the host's own spelling
/// (`ext4`/`vfat` on Linux; `NTFS`/`FAT32`/`exFAT`/`ReFS` on
/// Windows) — case-insensitive classification is the consumer's job
/// (see `datamigrate::plan::classify_fs`).
#[must_use]
pub fn filesystem_at(path: &Path) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let mounts = std::fs::read_to_string("/proc/mounts").ok()?;
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let kind = parse_mounts(&mounts, &target);
        (kind != "unknown").then_some(kind)
    }
    #[cfg(windows)]
    {
        windows_filesystem_at(path)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = path;
        None
    }
}

/// The volume root (`C:\`, `\\server\share\`) of `path` as wide text,
/// or `None` when `path` names no drive/UNC volume. Relative paths
/// resolve against the current directory first. A bare drive (`C:`)
/// or drive root (`C:\`) both name that volume; the spelling after
/// the root is irrelevant to `GetVolumeInformationW`, which reports
/// on the volume, so the root alone is passed.
#[cfg(windows)]
fn volume_root_wide(path: &Path) -> Option<Vec<u16>> {
    let cwd = std::env::current_dir().ok()?;
    volume_root_wide_str(&path.to_string_lossy(), &cwd.to_string_lossy())
}

/// Pure core of [`volume_root_wide`] over text: `path` and the
/// injected `cwd` are taken as strings (forward slashes normalized),
/// so the drive/UNC spelling rules are table-tested on every host —
/// a relative `path` resolves against `cwd`, a rooted one (drive
/// letter, UNC, or root-relative `\...`) stands alone, and an empty
/// `cwd` with a relative `path` names no volume. The Windows caller
/// passes the real current directory.
#[cfg(any(windows, test))]
fn volume_root_wide_str(path: &str, cwd: &str) -> Option<Vec<u16>> {
    let path = path.replace('/', "\\");
    let cwd = cwd.replace('/', "\\");
    let bytes = path.as_bytes();
    let rooted = path.starts_with('\\')
        || (bytes.first().is_some_and(|byte| byte.is_ascii_alphabetic())
            && bytes.get(1) == Some(&b':'));
    let text = if rooted {
        path
    } else if cwd.is_empty() {
        return None;
    } else {
        format!("{}\\{}", cwd.trim_end_matches('\\'), path)
    };
    let root: String = if let Some(unc) = text.strip_prefix("\\\\") {
        // `\\server\share\...` — the root is server + share.
        let mut parts = unc.split('\\').filter(|part| !part.is_empty());
        let server = parts.next()?;
        let share = parts.next()?;
        format!("\\\\{server}\\{share}\\")
    } else {
        let bytes = text.as_bytes();
        let drive = bytes.first().filter(|byte| byte.is_ascii_alphabetic())?;
        if bytes.get(1) != Some(&b':') {
            return None;
        }
        format!("{}:\\", *drive as char)
    };
    let mut wide: Vec<u16> = root.encode_utf16().collect();
    wide.push(0);
    Some(wide)
}

/// Windows filesystem kind at `path` via `GetVolumeInformationW` on
/// the path's volume root: `Some(kind)` (`NTFS`, `FAT32`, …) when the
/// API answers, `None` otherwise (no drive/UNC root, API failure).
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "the single GetVolumeInformationW call below; its SAFETY invariant is on the block"
)]
fn windows_filesystem_at(path: &Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;

    let root = volume_root_wide(path)?;
    let mut name_buffer = [0_u16; 64];
    // SAFETY: `root` is NUL-terminated and outlives the call;
    // `name_buffer` is a valid writable span of
    // `name_buffer.len()` wide chars; every other buffer is null,
    // which the API documents as "not wanted".
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name_buffer.as_mut_ptr(),
            u32::try_from(name_buffer.len()).ok()?,
        )
    };
    if ok == 0 {
        return None;
    }
    let kind = crate::wide::utf16z_lossy(&name_buffer);
    let kind = kind.trim();
    (!kind.is_empty()).then(|| kind.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{filesystem_at, parse_mounts, root_source, unescape_mount_field};
    use std::path::Path;

    /// The kernel escapes whitespace and backslash in mount-table fields;
    /// decoding only `\040` would leave tabs, newlines and backslashes
    /// inside path spellings that can never match a real directory.
    #[test]
    fn mount_fields_decode_every_octal_escape() {
        assert_eq!(unescape_mount_field(r"/mnt/a\040b"), "/mnt/a b");
        assert_eq!(unescape_mount_field(r"/mnt/a\011b"), "/mnt/a\tb");
        assert_eq!(unescape_mount_field(r"/mnt/a\012b"), "/mnt/a\nb");
        assert_eq!(unescape_mount_field(r"/mnt/a\134b"), r"/mnt/a\b");
        // Unknown escapes stay literal, and a trailing backslash survives.
        assert_eq!(unescape_mount_field(r"/mnt/a\041b"), r"/mnt/a\041b");
        assert_eq!(unescape_mount_field(r"/mnt/tail\"), r"/mnt/tail\");
        assert_eq!(unescape_mount_field(r"\040\011\012\134"), " \t\n\\");
        assert_eq!(unescape_mount_field("plain"), "plain");
        assert_eq!(unescape_mount_field(""), "");
    }

    /// Every escape decodes before the longest-prefix match, so a mount
    /// point containing a tab, newline or backslash still matches.
    #[test]
    fn parse_mounts_decodes_all_escapes_before_matching() {
        let mounts = "\
/dev/sda1 /mnt/ta\\011b ext4 rw 0 0
/dev/sda2 /mnt/new\\012line xfs rw 0 0
/dev/sda3 /mnt/back\\134slash btrfs rw 0 0
";
        assert_eq!(parse_mounts(mounts, Path::new("/mnt/ta\tb/x")), "ext4");
        assert_eq!(parse_mounts(mounts, Path::new("/mnt/new\nline")), "xfs");
        assert_eq!(
            parse_mounts(mounts, Path::new(r"/mnt/back\slash/y")),
            "btrfs"
        );
    }

    const MOUNTS: &str = "\
/dev/sda1 / ext4 rw 0 0
/dev/sdb1 /home btrfs rw 0 0
/dev/sdc1 /home/user/My\\040Folder xfs rw 0 0
tmpfs /run tmpfs rw 0 0
";

    #[test]
    fn longest_containing_mount_wins() {
        assert_eq!(
            parse_mounts(MOUNTS, Path::new("/home/user/My Folder/portable")),
            "xfs"
        );
        assert_eq!(parse_mounts(MOUNTS, Path::new("/home/other")), "btrfs");
        assert_eq!(parse_mounts(MOUNTS, Path::new("/")), "ext4");
        assert_eq!(parse_mounts(MOUNTS, Path::new("/srv/data")), "ext4");
        // A longer sibling name sharing the mount-point prefix text is
        // not contained by it; the root mount still is.
        assert_eq!(
            parse_mounts(MOUNTS, Path::new("/home/user/My FolderX")),
            "btrfs"
        );
        assert_eq!(parse_mounts(MOUNTS, Path::new("/home/user2/x")), "btrfs");
    }

    #[test]
    fn no_matching_mount_is_unknown() {
        assert_eq!(parse_mounts("", Path::new("/")), "unknown");
        assert_eq!(
            parse_mounts("garbage\n/dev/sda1\n", Path::new("/")),
            "unknown"
        );
        // A table without a root mount cannot contain anything.
        assert_eq!(
            parse_mounts("tmpfs /run tmpfs rw 0 0\n", Path::new("/home/x")),
            "unknown"
        );
    }

    #[test]
    fn root_source_is_the_last_root_mounts_device() {
        let mounts = "\
tmpfs /run tmpfs rw,nosuid 0 0
/dev/sda1 /boot/efi vfat rw 0 0
/dev/sda2 / ext4 rw,relatime 0 1
/dev/mapper/fancy / ext4 rw 0 0
";
        // The last stacked / mount wins, like the mount table itself.
        assert_eq!(root_source(mounts).as_deref(), Some("/dev/mapper/fancy"));
        // The source field is decoded with the same escape table.
        assert_eq!(
            root_source("/dev/disk\\040name / ext4 rw 0 0\n").as_deref(),
            Some("/dev/disk name")
        );
        assert_eq!(root_source("tmpfs /run tmpfs rw 0 0\n"), None);
        assert_eq!(root_source("garbage line\n/dev/sda1\n"), None);
        assert_eq!(root_source(""), None);
    }

    #[test]
    fn filesystem_at_never_panics_and_stays_unknown_without_a_live_source() {
        // The live probe's contract: a readable answer or `None`, never
        // a panic — and hosts with neither a mount table nor the volume
        // API (macOS today) always answer `None`.
        let _found = filesystem_at(Path::new("/"));
        #[cfg(not(any(target_os = "linux", windows)))]
        assert_eq!(_found, None);
    }

    /// The Windows volume probe answers for a real directory (the
    /// system temp dir) with a non-empty label such as `NTFS`.
    #[cfg(windows)]
    #[test]
    fn filesystem_at_answers_on_windows_for_an_existing_dir() {
        let temp = std::env::temp_dir();
        let found = filesystem_at(&temp)
            .unwrap_or_else(|| panic!("temp dir {} must have a volume", temp.display()));
        assert!(!found.trim().is_empty(), "volume label must be non-empty");
    }

    /// The volume-root spelling: drive roots keep only `X:\`, UNC
    /// paths keep `\\server\share\`, and relative paths resolve
    /// through the current directory (drive-backed in the tests).
    #[cfg(windows)]
    #[test]
    fn volume_root_wide_spells_drive_and_unc_roots() {
        use super::volume_root_wide;

        let spell = |wide: &[u16]| String::from_utf16_lossy(&wide[..wide.len().saturating_sub(1)]);
        assert_eq!(
            spell(&volume_root_wide(Path::new(r"C:\Users\x\data")).expect("drive")),
            r"C:\"
        );
        assert_eq!(
            spell(&volume_root_wide(Path::new("C:")).expect("bare drive")),
            r"C:\"
        );
        assert_eq!(
            spell(&volume_root_wide(Path::new("C:/Users/x")).expect("fwd slashes")),
            r"C:\"
        );
        assert_eq!(
            spell(&volume_root_wide(Path::new(r"\\nas\share\folder")).expect("unc")),
            r"\\nas\share\"
        );
        // A relative path takes the current directory's drive.
        let relative = volume_root_wide(Path::new("nested/dir")).expect("relative");
        let current = std::env::current_dir().expect("cwd");
        let expected = format!(
            "{}:\\",
            current
                .to_string_lossy()
                .chars()
                .next()
                .expect("drive letter")
        );
        assert_eq!(spell(&relative), expected);
    }

    /// The pure text core (both the drive and UNC legs, on every
    /// host) with the cwd injected: absolute spellings ignore the
    /// cwd, relative ones resolve against it, and a root-relative or
    /// cwd-less spelling names no volume.
    #[test]
    fn volume_root_wide_str_spells_drive_and_unc_with_injected_cwd() {
        use super::volume_root_wide_str;

        let spell = |wide: &[u16]| String::from_utf16_lossy(&wide[..wide.len().saturating_sub(1)]);
        let cwd = r"D:\work\proj";
        let cases: &[(&str, &str, Option<&str>)] = &[
            (r"C:\Users\x\data", cwd, Some(r"C:\")),
            ("C:", cwd, Some(r"C:\")),
            ("C:/Users/x", cwd, Some(r"C:\")),
            ("c:data", cwd, Some(r"c:\")),
            (r"\\nas\share\folder", cwd, Some(r"\\nas\share\")),
            ("//nas/share/folder", cwd, Some(r"\\nas\share\")),
            ("nested/dir", cwd, Some(r"D:\")),
            ("nested\\dir", r"E:\", Some(r"E:\")),
            ("", cwd, Some(r"D:\")),
            (r"\Users\x", cwd, None),
            ("relative", "", None),
            (r"\\nas", cwd, None),
            ("1:\\x", "", None),
        ];
        for (path, cwd, expected) in cases {
            let got = volume_root_wide_str(path, cwd).map(|wide| spell(&wide));
            assert_eq!(
                got.as_deref(),
                *expected,
                "path={path:?} cwd={cwd:?} -> root {expected:?}"
            );
        }
        // The wide form is NUL-terminated for the Win32 call.
        let wide = volume_root_wide_str(r"C:\x", cwd).expect("drive");
        assert_eq!(*wide.last().expect("terminator"), 0);
    }
}
