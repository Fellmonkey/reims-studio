//! App icon cache: PNG validation, base64 decoding, ICO wrapping and the
//! on-disk icon directories shared with the Stream engine.
//!
//! The guest reports 256×256 PNG icons (`IconEntry { bundle, sha256, png }`).
//! PNGs are stored by content hash under `runtime/app-icons/<sha>.png` and
//! wrapped into PNG-in-ICO files under `vms/<vm>/app-icons/<bundle>.ico`,
//! the directory the Stream engine's Win32 `SetIcon` path reads.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use sha2::{Digest as _, Sha256};

/// Relative icon reference prefix stored in `apps.json`.
pub(crate) const ICON_REF_PREFIX: &str = "app-icons/";
/// Maximum decoded PNG size from the protocol.
pub(crate) const MAX_ICON_BYTES: usize = 65_536;
/// Maximum base64 length of an icon from the protocol.
pub(crate) const MAX_ICON_BASE64_BYTES: usize = 87_384;
/// Required icon edge in pixels.
pub(crate) const ICON_SIZE: u32 = 256;
/// PNG signature.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
/// The single icon entry header + payload of a PNG-in-ICO file.
const ICO_HEADER_BYTES: usize = 6 + 16;

/// Lowercase hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Whether `value` is a canonical 64-character lowercase SHA-256 hex string.
pub(crate) fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Whether `icon` is a valid registry icon reference (`app-icons/<64hex>.png`).
pub(crate) fn valid_icon_ref(icon: &str) -> bool {
    icon_file_name(icon).is_some()
}

/// File name inside `app-icons/` for a valid icon reference.
pub(crate) fn icon_file_name(icon: &str) -> Option<&str> {
    let rest = icon.strip_prefix(ICON_REF_PREFIX)?;
    let stem = rest.strip_suffix(".png")?;
    is_sha256_hex(stem).then_some(rest)
}

/// Decodes standard base64 (with optional `=` padding), refusing outputs over
/// `max_bytes`. Invalid characters fail closed.
pub(crate) fn decode_base64(input: &str, max_bytes: usize) -> Option<Vec<u8>> {
    if input.len() > MAX_ICON_BASE64_BYTES {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let mut accumulator: u32 = 0;
    let mut bits = 0_u32;
    let mut padding = 0_usize;
    for &byte in bytes {
        if byte == b'=' {
            padding += 1;
            if padding > 2 {
                return None;
            }
            continue;
        }
        if padding > 0 {
            return None;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((accumulator >> bits) & 0xff).ok()?);
            if out.len() > max_bytes {
                return None;
            }
        }
    }
    // A lone leftover 6-bit group is malformed; nonzero discarded bits are too.
    if bits >= 6 || (bits > 0 && (accumulator & ((1 << bits) - 1)) != 0) {
        return None;
    }
    Some(out)
}

/// Validates the protocol's icon PNG contract: PNG signature, 256×256 IHDR,
/// RGB or RGBA 8-bit, and the 64 KiB size cap.
pub(crate) fn valid_icon_png(bytes: &[u8]) -> bool {
    if bytes.len() < 33 || bytes.len() > MAX_ICON_BYTES {
        return false;
    }
    if bytes[..8] != PNG_SIGNATURE {
        return false;
    }
    let length = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if length != 13 || &bytes[12..16] != b"IHDR" {
        return false;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let bit_depth = bytes[24];
    let color_type = bytes[25];
    width == ICON_SIZE && height == ICON_SIZE && bit_depth == 8 && matches!(color_type, 2 | 6)
}

/// Wraps a 256×256 PNG in a single-image ICO container (PNG-in-ICO, Vista+).
pub(crate) fn png_to_ico(png: &[u8]) -> Vec<u8> {
    let mut ico = Vec::with_capacity(ICO_HEADER_BYTES + png.len());
    // ICONDIR: reserved 0, type 1 (icon), count 1.
    ico.extend_from_slice(&0_u16.to_le_bytes());
    ico.extend_from_slice(&1_u16.to_le_bytes());
    ico.extend_from_slice(&1_u16.to_le_bytes());
    // ICONDIRENTRY: 0×0 means 256 px; 1 plane, 32 bpp.
    ico.push(0);
    ico.push(0);
    ico.push(0);
    ico.push(0);
    ico.extend_from_slice(&1_u16.to_le_bytes());
    ico.extend_from_slice(&32_u16.to_le_bytes());
    let png_len = u32::try_from(png.len()).unwrap_or(u32::MAX);
    let header_len = u32::try_from(ICO_HEADER_BYTES).unwrap_or(22);
    ico.extend_from_slice(&png_len.to_le_bytes());
    ico.extend_from_slice(&header_len.to_le_bytes());
    ico.extend_from_slice(png);
    ico
}

/// Whether `bundle` is usable as a single `<bundle>.ico` file name.
pub(crate) fn safe_bundle_file_name(bundle: &str) -> bool {
    !bundle.is_empty()
        && bundle.len() <= 128
        && bundle != "."
        && bundle != ".."
        && !bundle
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

/// Runtime PNG icon directory: `<root>/vms/<vm>/runtime/app-icons`.
pub(crate) fn runtime_icon_dir(root: &Path, vm: &str) -> std::path::PathBuf {
    crate::vm_paths::runtime_dir(root, vm).join("app-icons")
}

/// Engine ICO directory: `<root>/vms/<vm>/app-icons` (the engine default).
pub(crate) fn engine_icon_dir(root: &Path, vm: &str) -> std::path::PathBuf {
    root.join("vms").join(vm).join("app-icons")
}

/// Ensures a private directory exists (0700 on Unix, best effort).
fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Writes a validated icon PNG into the runtime cache and its PNG-in-ICO
/// companion for `bundle` into the engine icon directory.
///
/// # Errors
///
/// Returns the directory, PNG or ICO write failure.
pub(crate) fn store_icon(
    root: &Path,
    vm: &str,
    bundle: &str,
    sha256: &str,
    png: &[u8],
) -> std::io::Result<()> {
    let png_dir = runtime_icon_dir(root, vm);
    ensure_dir(&png_dir)?;
    let png_path = png_dir.join(format!("{sha256}.png"));
    if !png_path.is_file() {
        crate::fsutil::write_atomic_private(&png_path, png)?;
    }
    if safe_bundle_file_name(bundle) {
        let ico_dir = engine_icon_dir(root, vm);
        ensure_dir(&ico_dir)?;
        let ico_path = ico_dir.join(format!("{bundle}.ico"));
        let wanted = png_to_ico(png);
        let unchanged = std::fs::read(&ico_path).is_ok_and(|existing| existing == wanted);
        if !unchanged {
            crate::fsutil::write_atomic(&ico_path, &wanted)?;
        }
    }
    Ok(())
}

/// Snapshot of which icon files the registry still references.
pub(crate) struct IconUsage {
    /// PNG file names under `runtime/app-icons` in use.
    pub png_files: HashSet<String>,
    /// Bundles with an icon (their `<bundle>.ico` is in use).
    pub ico_bundles: HashSet<String>,
}

/// Prunes unreferenced icon files from both icon directories, ignoring
/// missing directories and non-regular entries.
pub(crate) fn prune_unused(root: &Path, vm: &str, usage: &IconUsage) {
    prune_dir(&runtime_icon_dir(root, vm), &usage.png_files, false);
    let ico_names: HashSet<String> = usage
        .ico_bundles
        .iter()
        .filter(|bundle| safe_bundle_file_name(bundle))
        .map(|bundle| format!("{bundle}.ico"))
        .collect();
    prune_dir(&engine_icon_dir(root, vm), &ico_names, true);
}

fn prune_dir(dir: &Path, keep: &HashSet<String>, only_ico: bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if keep.contains(name) {
            continue;
        }
        if only_ico && !name.ends_with(".ico") {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_file() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Loads decoded icon handles for every valid icon reference, reusing
/// existing handles and dropping entries no longer referenced.
pub(crate) fn refresh_handles(
    root: &Path,
    vm: &str,
    apps: &[crate::apps_registry::AppRecord],
    handles: &mut HashMap<String, iced::widget::image::Handle>,
) {
    let runtime = crate::vm_paths::runtime_dir(root, vm);
    let mut kept = HashSet::new();
    for record in apps {
        let Some(icon) = record.icon.as_deref() else {
            continue;
        };
        kept.insert(icon.to_owned());
        if handles.contains_key(icon) {
            continue;
        }
        let Some(file) = icon_file_name(icon) else {
            continue;
        };
        if let Ok(bytes) = std::fs::read(runtime.join(ICON_REF_PREFIX).join(file)) {
            handles.insert(
                icon.to_owned(),
                iced::widget::image::Handle::from_bytes(bytes),
            );
        }
    }
    handles.retain(|key, _| kept.contains(key));
}

#[cfg(test)]
mod tests {
    use super::{
        decode_base64, png_to_ico, prune_dir, safe_bundle_file_name, sha256_hex, valid_icon_png,
        valid_icon_ref,
    };

    /// Minimal valid 256×256 8-bit RGBA PNG header plus padding.
    fn png_fixture() -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.extend_from_slice(&13_u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&256_u32.to_be_bytes());
        bytes.extend_from_slice(&256_u32.to_be_bytes());
        bytes.push(8);
        bytes.push(6);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&[0_u8; 12]);
        bytes
    }

    #[test]
    fn base64_decodes_and_rejects_bad_input() {
        assert_eq!(decode_base64("aGVsbG8=", 16), Some(b"hello".to_vec()));
        assert_eq!(decode_base64("", 16), Some(Vec::new()));
        assert_eq!(decode_base64("aGVsbG8", 16), Some(b"hello".to_vec()));
        assert_eq!(decode_base64("aGVsbG8!", 16), None);
        assert_eq!(decode_base64("a", 16), None);
        assert_eq!(decode_base64("aGVsbG8=", 2), None);
        assert_eq!(decode_base64("aG=VsbG8=", 16), None);
        assert_eq!(decode_base64("aGVsbG9=", 16), None, "nonzero pad bits");
    }

    #[test]
    fn png_validation_checks_signature_ihdr_and_size() {
        let png = png_fixture();
        assert!(valid_icon_png(&png));
        let mut wrong_size = png.clone();
        wrong_size[16..20].copy_from_slice(&128_u32.to_be_bytes());
        assert!(!valid_icon_png(&wrong_size));
        let mut wrong_sig = png.clone();
        wrong_sig[0] = 0;
        assert!(!valid_icon_png(&wrong_sig));
        let mut wrong_type = png.clone();
        wrong_type[25] = 0;
        assert!(!valid_icon_png(&wrong_type));
        let mut too_big = png.clone();
        too_big.resize(65_537, 0);
        assert!(!valid_icon_png(&too_big));
    }

    #[test]
    fn ico_wraps_png_with_the_vista_header() {
        let png = png_fixture();
        let ico = png_to_ico(&png);
        assert_eq!(ico.len(), 22 + png.len());
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 0);
        assert_eq!(ico[7], 0);
        assert_eq!(u16::from_le_bytes([ico[10], ico[11]]), 1);
        assert_eq!(u16::from_le_bytes([ico[12], ico[13]]), 32);
        assert_eq!(
            u32::from_le_bytes([ico[14], ico[15], ico[16], ico[17]]),
            u32::try_from(png.len()).expect("png fits u32")
        );
        assert_eq!(u32::from_le_bytes([ico[18], ico[19], ico[20], ico[21]]), 22);
        assert_eq!(&ico[22..], &png[..]);
    }

    #[test]
    fn icon_references_and_bundle_names_are_strict() {
        let sha = sha256_hex(b"x");
        assert!(valid_icon_ref(&format!("app-icons/{sha}.png")));
        assert!(!valid_icon_ref(&format!("../{sha}.png")));
        assert!(!valid_icon_ref(&format!(
            "app-icons/{}.png",
            sha.to_uppercase()
        )));
        assert!(!valid_icon_ref("app-icons/short.png"));
        assert!(safe_bundle_file_name("com.apple.Safari"));
        assert!(!safe_bundle_file_name(""));
        assert!(!safe_bundle_file_name(".."));
        assert!(!safe_bundle_file_name("a/b"));
        assert!(!safe_bundle_file_name("C:evil"));
    }

    #[test]
    fn prune_keeps_referenced_files_and_removes_the_rest() {
        let directory = tempfile::tempdir().expect("temp dir");
        let keep_name = format!("{}.png", "a".repeat(64));
        std::fs::write(directory.path().join(&keep_name), b"keep").expect("keep");
        std::fs::write(directory.path().join("stale.png"), b"stale").expect("stale");
        std::fs::write(directory.path().join("notes.txt"), b"other").expect("other");
        let keep_set = std::collections::HashSet::from([keep_name.clone()]);
        prune_dir(directory.path(), &keep_set, false);
        assert!(directory.path().join(&keep_name).exists());
        assert!(!directory.path().join("stale.png").exists());
        assert!(!directory.path().join("notes.txt").exists());
    }
}
