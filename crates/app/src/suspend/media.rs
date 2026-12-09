//! Attached-media parsing from QMP `query-block` replies.

use std::io::BufReader;
use std::path::{Path, PathBuf};

use crate::qmp::{QmpStream, execute_command};

fn normalize_media_path(name: &str) -> String {
    let name = name.strip_prefix(r"\\?\").unwrap_or(name);
    name.replace('\\', "/")
}

/// Whether a QMP-reported filename is absolute, on either host flavour.
///
/// `Path::is_absolute` follows the build host: on Linux it rejects the
/// Windows paths QEMU reports there in fixtures (and vice versa), which made
/// the resolver join an absolute `C:/vm/disk.qcow2` onto the VM directory
/// and double the prefix. A drive root (`C:/`, `C:\`) or a UNC prefix
/// (`\\server\share`) is absolute regardless of the host; a bare drive
/// prefix (`C:disk.qcow2`) stays relative, as on Windows.
pub(super) fn media_path_is_absolute(filename: &str) -> bool {
    if Path::new(filename).is_absolute() {
        return true;
    }
    let bytes = filename.as_bytes();
    let drive_root = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\');
    // Rooted on either host (`/vm/x` has no prefix for Windows `is_absolute`,
    // `\\server\share` has no root for Unix), and UNC shares.
    let rooted = filename.starts_with(['/', '\\']);
    drive_root || rooted
}

/// Lists the inserted media of every block device, backing chains included.
///
/// # Errors
///
/// Returns an error when a device has no identifiable backing media or when
/// QEMU reports no media: such a snapshot could not be resumed reliably.
pub(crate) fn attached_files(
    reader: &mut BufReader<QmpStream>,
    vm_dir: &Path,
) -> Result<Vec<String>, String> {
    let devices = execute_command(reader, "query-block", None)?;
    parse_attached_files(&devices, vm_dir)
}

/// Parses a `query-block` reply into sorted media paths.
///
/// A `json:` image is a QEMU-generated snapshot-mode overlay (for example the
/// installer attached with `snapshot=on`), not a file on disk: the wrapper is
/// skipped and its backing image is the real media. A `json:` image without a
/// backing image is genuinely non-persistent and is rejected.
pub(super) fn parse_attached_files(
    devices: &serde_json::Value,
    vm_dir: &Path,
) -> Result<Vec<String>, String> {
    let Some(devices) = devices.as_array() else {
        return Err(String::from("QMP query-block returned no device list"));
    };
    let mut paths: Vec<String> = Vec::new();
    for device in devices {
        let Some(inserted) = device.get("inserted").filter(|value| !value.is_null()) else {
            continue;
        };
        let device_name = device
            .get("device")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let backing_declared = inserted
            .get("backing_file")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| !name.is_empty());
        let mut image = inserted.get("image").filter(|value| !value.is_null());
        if image.is_none()
            || (backing_declared
                && image.is_some_and(|img| {
                    img.get("backing-image")
                        .is_none_or(serde_json::Value::is_null)
                }))
        {
            return Err(format!(
                "cannot identify the complete attached disk of {device_name}"
            ));
        }
        while let Some(current) = image {
            let filename = current
                .get("filename")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if filename.is_empty() {
                return Err(format!("block device {device_name} has no filename"));
            }
            if filename.starts_with("json:") {
                image = current
                    .get("backing-image")
                    .filter(|value| !value.is_null());
                if image.is_none() {
                    return Err(format!(
                        "block device {device_name} uses a non-persistent image without a backing file; eject it before suspending"
                    ));
                }
                continue;
            }
            let resolved = if media_path_is_absolute(filename) {
                PathBuf::from(filename)
            } else {
                vm_dir.join(filename)
            };
            paths.push(normalize_media_path(&resolved.to_string_lossy()));
            image = current
                .get("backing-image")
                .filter(|value| !value.is_null());
        }
    }
    if paths.is_empty() {
        return Err(String::from("QEMU reported no attached media"));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}
