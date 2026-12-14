//! QEMU extra-args management for the REIMSPROV USB disk.
//!
//! Port of `MergeProvisionArgs` / `StripProvisionArgs` from the Reims-Go
//! reference (`helper_args.go`). The Go versions take and return one
//! args string split with `qmp.SplitArgs`; here the primary API works on
//! token slices (Studio's [`crate::args::split_args`] /
//! [`crate::args::join_args`] own string quoting, so a token containing
//! spaces needs no quoting at this layer), with string wrappers matching
//! the Go signatures for callers holding the raw `extra_args` string.

use std::path::Path;

use crate::args::{join_args, split_args};

/// Removes every REIMSPROV `-drive`/`-device` pair from tokenized QEMU
/// extra args, leaving all other tokens intact and in order.
pub(crate) fn strip_provision_args(existing: &[String]) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::with_capacity(existing.len());
    let mut index = 0_usize;
    while index < existing.len() {
        let token = &existing[index];
        if token == "-drive"
            && existing
                .get(index + 1)
                .is_some_and(|next| next.contains("id=reimsprov,"))
        {
            index += 2;
            continue;
        }
        if token == "-device"
            && existing
                .get(index + 1)
                .is_some_and(|next| next.contains("id=reimsprov-dev,"))
        {
            index += 2;
            continue;
        }
        cleaned.push(token.clone());
        index += 1;
    }
    cleaned
}

/// Idempotently attaches `path` as the read-only REIMSPROV USB storage
/// volume on `xhci.0`: strips any previous provision pair first, so
/// `merge(merge(x, p), p) == merge(x, p)` at the token level.
///
/// QEMU drive syntax escapes commas by doubling them, and Windows
/// backslashes become forward slashes (the Go reference behavior);
/// spaces need no escaping in a token — [`join_args`] quotes when a
/// caller serializes tokens back to a string.
pub(crate) fn merge_provision_args(existing: &[String], path: &Path) -> Vec<String> {
    let mut merged = strip_provision_args(existing);
    merged.extend(reims_platform::adapter::provision_usb_args(
        &path.to_string_lossy(),
    ));
    merged
}

/// String form of [`strip_provision_args`] (the Go `StripProvisionArgs`).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Go-signature string wrapper: the token forms are wired into the VM lifecycle, string callers are not yet; pinned by tests"
    )
)]
pub(crate) fn strip_provision_args_str(existing: &str) -> String {
    join_args(&strip_provision_args(&split_args(existing)))
}

/// String form of [`merge_provision_args`] (the Go `MergeProvisionArgs`).
/// Quoting is delegated to [`join_args`]: a drive token with spaces is
/// double-quoted exactly like the Go version's manual quoting.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Go-signature string wrapper: the token forms are wired into the VM lifecycle, string callers are not yet; pinned by tests"
    )
)]
pub(crate) fn merge_provision_args_str(existing: &str, path: &Path) -> String {
    join_args(&merge_provision_args(&split_args(existing), path))
}

#[cfg(test)]
mod tests {
    use super::{
        merge_provision_args, merge_provision_args_str, strip_provision_args,
        strip_provision_args_str,
    };
    use crate::args::{join_args, split_args};
    use std::path::Path;

    fn tokens(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| String::from(*item)).collect()
    }

    #[test]
    fn merge_attaches_drive_and_device_with_forward_slashes() {
        let merged = merge_provision_args(
            &tokens(&["-cpu", "host"]),
            Path::new(r"D:\Data\vms\mac\.reims-studio-provision.img"),
        );
        assert_eq!(
            merged,
            tokens(&[
                "-cpu",
                "host",
                "-drive",
                "id=reimsprov,if=none,format=raw,readonly=on,file=D:/Data/vms/mac/.reims-studio-provision.img",
                "-device",
                "usb-storage,id=reimsprov-dev,drive=reimsprov,bus=xhci.0",
            ])
        );
    }

    #[test]
    fn merge_is_idempotent_and_strip_restores_originals() {
        // Port of the Go provision_args_test.go scenario.
        let base = tokens(&["-cpu", "host"]);
        let merged = merge_provision_args(&base, Path::new(r"D:\Data\vms\mac\prov.img"));
        assert_eq!(
            merge_provision_args(&merged, Path::new(r"D:\Data\vms\mac\prov.img")),
            merged
        );
        assert_eq!(strip_provision_args(&merged), base);

        let merged2 = merge_provision_args(&merged, Path::new(r"D:\My VMs\mac,1\prov.img"));
        // The new path replaces the old one — exactly one drive pair.
        assert_eq!(merged2.iter().filter(|token| *token == "-drive").count(), 1);
        assert!(merged2.iter().any(|token| token.contains("mac,,1")));
        assert_eq!(strip_provision_args(&merged2), base);
        assert_eq!(
            merge_provision_args(&merged2, Path::new(r"D:\My VMs\mac,1\prov.img")),
            merged2
        );
    }

    #[test]
    fn string_forms_round_trip_through_split_and_join() {
        let base = "-cpu host";
        let path = Path::new(r"D:\My VMs\mac,1\.reims-studio-provision.img");
        let merged = merge_provision_args_str(base, path);
        assert!(merged.contains("id=reimsprov,"), "{merged}");
        assert!(merged.contains("mac,,1"), "comma doubled: {merged}");
        assert!(
            merged.contains("\"id=reimsprov,"),
            "spaced token quoted: {merged}"
        );
        assert_eq!(merge_provision_args_str(&merged, path), merged);
        assert_eq!(
            strip_provision_args_str(&merged),
            base,
            "strip returns the original string"
        );
        // Quoted unrelated args survive a merge/strip cycle unchanged.
        let quoted = "-L \"D:/portable macOS/engines/e1/share/qemu\" -cpu host";
        let cycled = strip_provision_args_str(&merge_provision_args_str(quoted, path));
        assert_eq!(cycled, quoted);
        assert_eq!(
            split_args(&join_args(&merge_provision_args(&split_args(quoted), path))),
            merge_provision_args(&split_args(quoted), path)
        );
    }

    #[test]
    fn strip_leaves_unrelated_and_dangling_tokens_alone() {
        let input = tokens(&["-drive", "file=disk.qcow2,if=virtio", "-device", "-drive"]);
        assert_eq!(strip_provision_args(&input), input);
        assert_eq!(strip_provision_args(&[]), Vec::<String>::new());
        let attached = merge_provision_args(&[], Path::new("prov.img"));
        assert_eq!(attached.len(), 4);
        assert_eq!(strip_provision_args(&attached), Vec::<String>::new());
    }
}
