use std::path::PathBuf;

use proptest::prelude::*;

use super::linux_clipboard::{
    SeqRead, TEXT_READ_PREFERENCE, build_text_uri_list, choose_sequence_read, fold_sequence_hash,
    parse_clipboard_targets, parse_text_uri_list, sequence_fingerprint,
};
use super::{build_hdrop, dib_bytes_to_png, dib_to_png, parse_hdrop};

/// The clipboard image reader snapshots owned raw bytes under the lock and
/// converts them only after the guard dropped: the conversion helper runs
/// on owned slices, prefers a convertible DIB, falls back to a directly
/// published PNG with a valid signature, and rejects garbage.
#[cfg(windows)]
#[test]
fn image_snapshot_converts_owned_bytes_outside_the_clipboard_guard() {
    let dib = build_dib(40, 40, 1, 1, 0, &[0xFFFF_0000]);
    let converted =
        super::windows::image_snapshot_png(Some(&dib), None).expect("dib converts to png");
    assert_eq!(
        &converted[0..8],
        &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
    );
    let decoded = image::load_from_memory(&converted).expect("decodable png");
    assert_eq!((decoded.width(), decoded.height()), (1, 1));
    assert_eq!(decoded.to_rgba8().as_raw().as_slice(), &[255, 0, 0, 255]);

    let direct = b"\x89PNG\r\n\x1a\ndirect".to_vec();
    assert_eq!(
        super::windows::image_snapshot_png(None, Some(&direct)),
        Some(direct.clone()),
        "a valid direct PNG snapshot passes through"
    );
    assert_eq!(
        super::windows::image_snapshot_png(Some(&dib), Some(&direct)),
        Some(converted),
        "the DIB snapshot wins over the direct PNG"
    );
    assert_eq!(
        super::windows::image_snapshot_png(Some(b"not a dib"), Some(&direct)),
        Some(direct),
        "an undecodable DIB falls back to the direct PNG"
    );
    assert_eq!(
        super::windows::image_snapshot_png(None, Some(b"not png")),
        None
    );
    assert_eq!(super::windows::image_snapshot_png(None, None), None);
}

/// The pure conversion primitives the Windows snapshot helper composes:
/// a DIB converts to a valid PNG signature and the direct-PNG check
/// rejects non-PNG bytes on every host.
#[test]
fn dib_snapshot_primitives_convert_and_validate_on_every_host() {
    let dib = build_dib(40, 40, 1, 1, 0, &[0xFFFF_0000]);
    let converted = dib_bytes_to_png(&dib).expect("dib converts to png");
    assert_eq!(
        &converted[0..8],
        &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
    );
    assert!(reims_core::contracts::has_png_signature(&converted));
    assert!(!reims_core::contracts::has_png_signature(b"not png"));
}

#[test]
fn hdrop_round_trip_including_unicode() {
    let paths = vec![
        PathBuf::from(r"C:\plain\a.txt"),
        PathBuf::from("C:\\café\\文件-😀.png"),
        PathBuf::from(r"D:\spaces in name\b.bin"),
    ];
    let bytes = build_hdrop(&paths);
    assert_eq!(bytes.len() % 2, 0);
    assert_eq!(
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        20
    );
    assert_eq!(
        u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        1
    );
    assert_eq!(parse_hdrop(&bytes), paths);
}

#[test]
fn hdrop_empty_list_round_trip() {
    let bytes = build_hdrop(&[]);
    assert_eq!(bytes.len(), 22);
    assert!(parse_hdrop(&bytes).is_empty());
}

#[test]
fn hdrop_parses_ansi_payload() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&20u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"C:\\ansi\\one.txt");
    bytes.push(0);
    bytes.extend_from_slice(b"C:\\ansi\\two.txt");
    bytes.extend_from_slice(&[0, 0]);
    assert_eq!(
        parse_hdrop(&bytes),
        vec![
            PathBuf::from(r"C:\ansi\one.txt"),
            PathBuf::from(r"C:\ansi\two.txt"),
        ]
    );
}

#[test]
fn hdrop_invalid_inputs_are_empty() {
    assert!(parse_hdrop(&[]).is_empty());
    assert!(parse_hdrop(&[1, 2, 3]).is_empty());
    let mut bad_offset = build_hdrop(&[PathBuf::from("x")]);
    bad_offset[0..4].copy_from_slice(&10_000u32.to_le_bytes());
    assert!(parse_hdrop(&bad_offset).is_empty());
}

#[test]
fn dib_to_png_structure_and_bottom_up_order() {
    // Bottom row first in the DIB: red, green. Top row: blue, white.
    // Pixels are BGRA.
    let bgra: [u8; 16] = [
        0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
    ];
    let png = dib_to_png(2, 2, false, &bgra);
    let Some(png) = png else {
        panic!("expected PNG output");
    };
    assert_eq!(
        &png[0..8],
        &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
    );
    let decoded = image::load_from_memory(&png).expect("decodable PNG");
    assert_eq!((decoded.width(), decoded.height()), (2, 2));
    // Top row first in the PNG: blue, white, then red, green (RGBA).
    assert_eq!(
        decoded.to_rgba8().as_raw().as_slice(),
        &[
            0, 0, 255, 255, 255, 255, 255, 255, 255, 0, 0, 255, 0, 255, 0, 255
        ]
    );
}

#[test]
fn dib_to_png_top_down_order() {
    let bgra: [u8; 8] = [10, 20, 30, 40, 50, 60, 70, 80];
    let png = dib_to_png(1, 2, true, &bgra);
    let Some(png) = png else {
        panic!("expected PNG output");
    };
    let decoded = image::load_from_memory(&png).expect("decodable PNG");
    assert_eq!(
        decoded.to_rgba8().as_raw().as_slice(),
        &[30, 20, 10, 40, 70, 60, 50, 80]
    );
}
#[test]
fn dib_to_png_rejects_invalid_inputs() {
    assert!(dib_to_png(0, 2, false, &[0; 16]).is_none());
    assert!(dib_to_png(2, 0, false, &[0; 16]).is_none());
    assert!(dib_to_png(2, 2, false, &[0; 12]).is_none());
    assert!(dib_to_png(u32::MAX, u32::MAX, false, &[0; 4]).is_none());
}

#[test]
fn rgba_to_dib_builds_a_bottom_up_header_and_pixels() {
    use super::{png_to_dib, rgba_to_dib};
    // Top-down RGBA: red, green / blue, white.
    let rgba: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let dib = rgba_to_dib(2, 2, &rgba).expect("dib");
    assert_eq!(u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]), 40);
    assert_eq!(i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]), 2);
    assert_eq!(i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]), 2);
    assert_eq!(u16::from_le_bytes([dib[12], dib[13]]), 1);
    assert_eq!(u16::from_le_bytes([dib[14], dib[15]]), 32);
    assert_eq!(u32::from_le_bytes([dib[20], dib[21], dib[22], dib[23]]), 16);
    // Bottom row first, BGRA: blue, white, then red, green.
    assert_eq!(
        &dib[40..],
        &[
            255, 0, 0, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255,
        ]
    );
    // And the DIB converts back to a PNG with the original pixels.
    let png = dib_to_png(2, 2, false, &dib[40..]).expect("png");
    let back = png_to_dib(&png).expect("round-tripped dib");
    assert_eq!(back, dib);

    assert!(rgba_to_dib(0, 2, &rgba).is_none());
    assert!(rgba_to_dib(2, 2, &[0; 8]).is_none());
    assert!(png_to_dib(b"not a png").is_none());
    assert!(png_to_dib(&[]).is_none());
}

/// Builds a zero-filled DIB of `pixel_offset` bytes (header plus
/// any mask space) with the standard 32bpp header fields set for
/// `width` x `height` (signed, so negative height is top-down),
/// followed by `pixels` as little-endian `u32` values in file
/// order. Tests write any masks into the reserved bytes.
fn build_dib(
    header_size: u32,
    pixel_offset: usize,
    width: i32,
    height: i32,
    compression: u32,
    pixels: &[u32],
) -> Vec<u8> {
    let mut dib = vec![0u8; pixel_offset];
    dib[0..4].copy_from_slice(&header_size.to_le_bytes());
    dib[4..8].copy_from_slice(&width.to_le_bytes());
    dib[8..12].copy_from_slice(&height.to_le_bytes());
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&32u16.to_le_bytes());
    dib[16..20].copy_from_slice(&compression.to_le_bytes());
    dib[20..24].copy_from_slice(
        &u32::try_from(pixels.len() * 4)
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    for pixel in pixels {
        dib.extend_from_slice(&pixel.to_le_bytes());
    }
    dib
}

fn write_mask(dib: &mut [u8], offset: usize, mask: u32) {
    dib[offset..offset + 4].copy_from_slice(&mask.to_le_bytes());
}

fn png_rgba(png: &[u8]) -> Vec<u8> {
    image::load_from_memory(png)
        .expect("decodable PNG")
        .to_rgba8()
        .into_raw()
}

// Pixel `u32` values packed with the standard masks
// (R 0x00FF0000, G 0x0000FF00, B 0x000000FF, A 0xFF000000):
// red, green, blue, white fully opaque.
const STD_RED: u32 = 0xFFFF_0000;
const STD_GREEN: u32 = 0xFF00_FF00;
const STD_BLUE: u32 = 0xFF00_00FF;
const OPAQUE_WHITE: u32 = 0xFFFF_FFFF;
// Top-down RGBA of the 2x2 image red/green over blue/white.
const RGBA_2X2: [u8; 16] = [
    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
];

#[test]
fn dib_bytes_to_png_bi_rgb_round_trips() {
    use super::rgba_to_dib;
    let dib = rgba_to_dib(2, 2, &RGBA_2X2).expect("dib");
    let png = dib_bytes_to_png(&dib).expect("png from BI_RGB dib");
    assert_eq!(png_rgba(&png), RGBA_2X2);
}

#[test]
fn dib_bytes_to_png_bitfields_standard_masks_bottom_up() {
    // 40-byte header: the three masks follow it, pixels at 52,
    // bottom row (blue, white) first.
    let mut dib = build_dib(
        40,
        52,
        2,
        2,
        3,
        &[STD_BLUE, OPAQUE_WHITE, STD_RED, STD_GREEN],
    );
    write_mask(&mut dib, 40, 0x00FF_0000);
    write_mask(&mut dib, 44, 0x0000_FF00);
    write_mask(&mut dib, 48, 0x0000_00FF);
    let png = dib_bytes_to_png(&dib).expect("png from bitfields dib");
    assert_eq!(png_rgba(&png), RGBA_2X2);
}

#[test]
fn dib_bytes_to_png_bitfields_top_down() {
    let mut dib = build_dib(
        40,
        52,
        2,
        -2,
        3,
        &[STD_RED, STD_GREEN, STD_BLUE, OPAQUE_WHITE],
    );
    write_mask(&mut dib, 40, 0x00FF_0000);
    write_mask(&mut dib, 44, 0x0000_FF00);
    write_mask(&mut dib, 48, 0x0000_00FF);
    let png = dib_bytes_to_png(&dib).expect("png from top-down bitfields dib");
    assert_eq!(png_rgba(&png), RGBA_2X2);
}

#[test]
fn dib_bytes_to_png_bitfields_reversed_masks_swap_r_and_b() {
    // R mask in the low byte and B mask in the third byte: pixels
    // are packed accordingly (RGBA order in memory), so the
    // decoder must swap R/B back. No alpha mask (40-byte header):
    // alpha is implied opaque.
    // Packed values: blue 0xFFFF0000, white, red 0xFF0000FF, green.
    let mut dib = build_dib(
        40,
        52,
        2,
        2,
        3,
        &[0xFFFF_0000, OPAQUE_WHITE, 0xFF00_00FF, STD_GREEN],
    );
    write_mask(&mut dib, 40, 0x0000_00FF);
    write_mask(&mut dib, 44, 0x0000_FF00);
    write_mask(&mut dib, 48, 0x00FF_0000);
    let png = dib_bytes_to_png(&dib).expect("png from reversed-mask dib");
    assert_eq!(png_rgba(&png), RGBA_2X2);
}

#[test]
fn dib_bytes_to_png_bitfields_v5_header_with_alpha_mask() {
    // BITMAPV5HEADER (124 bytes): masks inside the header at
    // 40/44/48 plus alpha at 52, pixels at 124. Reversed R/B masks
    // with a half-transparent red pixel prove the alpha channel
    // is extracted through its mask, not passed through.
    let mut dib = build_dib(
        124,
        124,
        2,
        2,
        3,
        &[0xFFFF_0000, OPAQUE_WHITE, 0x8000_00FF, STD_GREEN],
    );
    write_mask(&mut dib, 40, 0x0000_00FF);
    write_mask(&mut dib, 44, 0x0000_FF00);
    write_mask(&mut dib, 48, 0x00FF_0000);
    write_mask(&mut dib, 52, 0xFF00_0000);
    let png = dib_bytes_to_png(&dib).expect("png from V5 dib");
    assert_eq!(
        png_rgba(&png),
        [
            255, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ]
    );
}

#[test]
fn dib_bytes_to_png_rejects_rle_truncated_and_bad_masks() {
    // Compression 1 (BI_RLE8) is never accepted, even at 32bpp.
    let rle = build_dib(
        40,
        40,
        2,
        2,
        1,
        &[STD_BLUE, OPAQUE_WHITE, STD_RED, STD_GREEN],
    );
    assert!(dib_bytes_to_png(&rle).is_none());

    // Truncated pixel array: only half the pixels present.
    let mut truncated = build_dib(40, 52, 2, 2, 3, &[STD_BLUE, OPAQUE_WHITE]);
    write_mask(&mut truncated, 40, 0x00FF_0000);
    write_mask(&mut truncated, 44, 0x0000_FF00);
    write_mask(&mut truncated, 48, 0x0000_00FF);
    assert!(dib_bytes_to_png(&truncated).is_none());

    // Truncated masks: a 40-byte-header bitfields DIB cut at 44
    // bytes cannot even hold its three masks.
    let mut short_masks = build_dib(40, 52, 2, 2, 3, &[STD_RED]);
    write_mask(&mut short_masks, 40, 0x00FF_0000);
    short_masks.truncate(44);
    assert!(dib_bytes_to_png(&short_masks).is_none());

    // Zero and non-8-bit masks are rejected.
    let mut zero_mask = build_dib(
        40,
        52,
        2,
        2,
        3,
        &[STD_RED, STD_GREEN, STD_BLUE, OPAQUE_WHITE],
    );
    write_mask(&mut zero_mask, 40, 0);
    write_mask(&mut zero_mask, 44, 0x0000_FF00);
    write_mask(&mut zero_mask, 48, 0x0000_00FF);
    assert!(dib_bytes_to_png(&zero_mask).is_none());

    let mut wide_mask = build_dib(
        40,
        52,
        2,
        2,
        3,
        &[STD_RED, STD_GREEN, STD_BLUE, OPAQUE_WHITE],
    );
    write_mask(&mut wide_mask, 40, 0x00FF_FF00);
    write_mask(&mut wide_mask, 44, 0x0000_FF00);
    write_mask(&mut wide_mask, 48, 0x0000_00FF);
    assert!(dib_bytes_to_png(&wide_mask).is_none());

    // bpp other than 32 is rejected even for bitfields.
    let mut bpp24 = build_dib(
        40,
        52,
        2,
        2,
        3,
        &[STD_RED, STD_GREEN, STD_BLUE, OPAQUE_WHITE],
    );
    write_mask(&mut bpp24, 40, 0x00FF_0000);
    write_mask(&mut bpp24, 44, 0x0000_FF00);
    write_mask(&mut bpp24, 48, 0x0000_00FF);
    bpp24[14..16].copy_from_slice(&24u16.to_le_bytes());
    assert!(dib_bytes_to_png(&bpp24).is_none());
}

#[test]
fn uri_list_round_trip_unicode_spaces_and_specials() {
    let paths = vec![
        PathBuf::from("/home/user/My Docs/café.txt"),
        PathBuf::from("/tmp/a#b?.png"),
        PathBuf::from("/plain/file.bin"),
    ];
    let payload = build_text_uri_list(&paths);
    assert_eq!(parse_text_uri_list(&payload), paths);
    assert!(payload.starts_with("file:///home/user/My%20Docs/"));
    assert!(payload.contains("%23"));
    assert!(payload.ends_with("\r\n"));
    assert_eq!(build_text_uri_list(&[]), "");
}

#[test]
fn uri_list_parses_crlf_comments_blanks_and_localhost() {
    let text = "# comment line\r\n\
        file:///tmp/a%20b.txt\r\n\
        \r\n\
        file://localhost/etc/hosts\n\
        plain text, not a uri\n\
        https://example.invalid/x\n";
    assert_eq!(
        parse_text_uri_list(text),
        vec![PathBuf::from("/tmp/a b.txt"), PathBuf::from("/etc/hosts"),]
    );
    assert!(parse_text_uri_list("").is_empty());
    assert!(parse_text_uri_list("# only a comment\r\n").is_empty());
}

#[test]
fn uri_list_skips_remote_authority_and_keeps_bad_escapes_literal() {
    assert!(parse_text_uri_list("file://nas/share/f.txt\r\n").is_empty());
    assert_eq!(
        parse_text_uri_list("file:///tmp/100%zz%.txt\n"),
        vec![PathBuf::from("/tmp/100%zz%.txt")]
    );
    // Percent-encoded UTF-8 decodes back to the original characters.
    assert_eq!(
        parse_text_uri_list("file:///caf%C3%A9.txt\n"),
        vec![PathBuf::from("/café.txt")]
    );
    // A multibyte first line cannot panic the scheme check.
    assert!(parse_text_uri_list("café résumé\n").is_empty());
}

#[test]
fn clipboard_targets_parse_whitespace_listings() {
    assert_eq!(
        parse_clipboard_targets(b"UTF8_STRING\ntext/uri-list\n"),
        ["UTF8_STRING", "text/uri-list"]
    );
    assert_eq!(
        parse_clipboard_targets(b"UTF8_STRING TARGETS image/png\r\n"),
        ["UTF8_STRING", "TARGETS", "image/png"]
    );
    assert!(parse_clipboard_targets(b"").is_empty());
    assert!(parse_clipboard_targets(b" \t\n").is_empty());
}

#[test]
fn sequence_fingerprint_is_deterministic_sensitive_and_nonzero() {
    let targets = vec!["UTF8_STRING".to_string(), "text/uri-list".to_string()];
    let first = sequence_fingerprint(&targets, Some(b"hello"), None);
    assert_ne!(first, 0);
    // Same selection, same fingerprint (poll stability) -- and the
    // target listing order does not matter.
    assert_eq!(first, sequence_fingerprint(&targets, Some(b"hello"), None));
    let reversed: Vec<String> = targets.iter().rev().cloned().collect();
    assert_eq!(first, sequence_fingerprint(&reversed, Some(b"hello"), None));
    // Any content change flips the fingerprint...
    assert_ne!(first, sequence_fingerprint(&targets, Some(b"hello!"), None));
    assert_ne!(first, sequence_fingerprint(&targets, None, None));
    // ...including an image swap behind identical targets, even a
    // same-length one (the image-only branch hashes full bytes).
    let image_targets = vec!["image/png".to_string()];
    let image_a = sequence_fingerprint(&image_targets, None, Some(b"\x89PNGaaaa"));
    let image_b = sequence_fingerprint(&image_targets, None, Some(b"\x89PNGbbbb"));
    assert_ne!(image_a, 0);
    assert_ne!(image_a, image_b);
    assert_ne!(
        image_a,
        sequence_fingerprint(&targets, Some(b"hello"), None)
    );
}

#[test]
fn fold_sequence_hash_never_returns_the_zero_sentinel() {
    assert_eq!(fold_sequence_hash(0), 1);
    // Upper and lower halves equal: the xor folds to exactly 0.
    assert_eq!(fold_sequence_hash(0x0000_0001_0000_0001), 1);
    assert_eq!(fold_sequence_hash(0x0000_002a_0000_002a), 1);
    assert_eq!(fold_sequence_hash(42), 42);
    assert_eq!(fold_sequence_hash(0x0000_0001_0000_0000), 1);
}

/// The sequence-read choice table (GAP-10): `text/uri-list`
/// beats every text alias, the preference order wins over
/// listing order, matching is case-insensitive, image-only
/// reads `image/png`, and anything else fingerprints targets
/// alone. The preference list itself is pinned: it must stay a
/// subset of the clip-tool crate's `TEXT_ALIASES`
/// (`crates/clip-tool/src/targets.rs` — currently equal, by
/// inspection; no dependency is taken on that crate).
#[test]
fn choose_sequence_read_follows_the_permutation_table() {
    assert_eq!(
        TEXT_READ_PREFERENCE,
        [
            "UTF8_STRING",
            "STRING",
            "text/plain",
            "text/plain;charset=utf-8"
        ],
        "subset of clip-tool TEXT_ALIASES (crates/clip-tool/src/targets.rs)"
    );
    let targets =
        |names: &[&str]| -> Vec<String> { names.iter().map(|name| String::from(*name)).collect() };
    let cases: &[(&[&str], SeqRead)] = &[
        (&[], SeqRead::Empty),
        // uri-list beats a listed-first text alias, any order.
        (
            &["UTF8_STRING", "text/uri-list"],
            SeqRead::Text("text/uri-list"),
        ),
        (
            &["text/uri-list", "UTF8_STRING"],
            SeqRead::Text("text/uri-list"),
        ),
        (&["TEXT/URI-LIST"], SeqRead::Text("text/uri-list")),
        // Preference order beats listing order.
        (&["STRING", "UTF8_STRING"], SeqRead::Text("UTF8_STRING")),
        (
            &["text/plain;charset=utf-8", "text/plain"],
            SeqRead::Text("text/plain"),
        ),
        (&["text/plain", "STRING"], SeqRead::Text("STRING")),
        (&["utf8_string"], SeqRead::Text("UTF8_STRING")),
        // Text beats image; image-only reads the PNG.
        (&["image/png", "UTF8_STRING"], SeqRead::Text("UTF8_STRING")),
        (&["image/png"], SeqRead::ImagePng),
        (&["IMAGE/PNG", "TARGETS"], SeqRead::ImagePng),
        // Neither text nor image (incl. compound_text-only,
        // GAP-10 asymmetry): targets alone.
        (&["compound_text"], SeqRead::TargetsOnly),
        (&["TARGETS", "TIMESTAMP"], SeqRead::TargetsOnly),
    ];
    for (names, expected) in cases {
        assert_eq!(
            choose_sequence_read(&targets(names)),
            *expected,
            "targets={names:?}"
        );
    }
}

/// Bundled-helper resolution: the `REIMS_CLIP_TOOL` override wins
/// over `exe_dir/reims-clip-tool`, both only when executable; a
/// missing or non-executable candidate resolves to `None` (the
/// platform then honestly reports no tool). The stub files are
/// real temp files so `is_executable_file` decides (on non-Unix
/// every regular file counts, so the rejection cases are
/// Unix-only assertions).
#[test]
fn bundled_clip_tool_resolution_prefers_override_then_exe_dir() {
    use super::resolve_bundled_clip_tool;
    use std::path::Path;

    let dir = std::env::temp_dir().join(format!("reims-clipboard-helper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("stub dir");
    let write_stub = |path: &Path, executable: bool| {
        std::fs::write(path, b"stub").expect("stub file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if executable { 0o755 } else { 0o644 };
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .expect("stub permissions");
        }
        #[cfg(not(unix))]
        {
            let _ = executable;
        }
    };

    let exe_dir = dir.join("exe");
    std::fs::create_dir_all(&exe_dir).expect("exe dir");
    let bundled = exe_dir.join("reims-clip-tool");
    let override_tool = dir.join("override-tool");

    // Nothing present: no helper, no tool is reported.
    assert_eq!(resolve_bundled_clip_tool(None, Some(&exe_dir)), None);
    assert_eq!(
        resolve_bundled_clip_tool(Some(&override_tool), Some(&exe_dir)),
        None
    );
    assert_eq!(resolve_bundled_clip_tool(None, None), None);

    // Bundled next to the exe is found.
    write_stub(&bundled, true);
    assert_eq!(
        resolve_bundled_clip_tool(None, Some(&exe_dir)),
        Some(bundled.clone())
    );

    // An executable override beats the bundled candidate.
    write_stub(&override_tool, true);
    assert_eq!(
        resolve_bundled_clip_tool(Some(&override_tool), Some(&exe_dir)),
        Some(override_tool.clone())
    );

    #[cfg(unix)]
    {
        // A non-executable override is ignored (falls back to the
        // bundled candidate, never shadows it with a dead path).
        write_stub(&override_tool, false);
        assert_eq!(
            resolve_bundled_clip_tool(Some(&override_tool), Some(&exe_dir)),
            Some(bundled.clone())
        );
        // And a non-executable bundled candidate does not count.
        write_stub(&bundled, false);
        assert_eq!(resolve_bundled_clip_tool(None, Some(&exe_dir)), None);
        assert_eq!(
            resolve_bundled_clip_tool(Some(&override_tool), Some(&exe_dir)),
            None
        );
    }

    // Empty override path behaves as unset on every platform.
    write_stub(&bundled, true);
    assert_eq!(
        resolve_bundled_clip_tool(Some(Path::new("")), Some(&exe_dir)),
        Some(bundled)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Stub tool scripts that never finish must not hang the
/// read/write entry points: both are bounded by the injected
/// timeout. The stubs are invoked by absolute path, so the test needs
/// no `PATH` mutation and no real clipboard session (Linux only
/// because the tools are shell scripts).
#[cfg(all(target_os = "linux", test))]
#[test]
fn linux_tool_invocations_are_bounded() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let dir = std::env::temp_dir().join(format!("reims-clipboard-bounded-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("stub dir");
    let stub = |name: &str| {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\nexec sleep 600\n").expect("stub script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("stub executable");
        path
    };
    let paste = stub("reims-clip-tool");
    let copy = stub("reims-clip-tool-copy");
    let bound = Duration::from_millis(100);

    let started = Instant::now();
    assert!(
        super::linux_impl::run_read_with_timeout(&paste, &["-t", "text/plain"], bound).is_none(),
        "a wedged paste tool yields no payload"
    );
    // A payload larger than the pipe buffer also proves the write-side
    // deadline: the stub never reads stdin.
    let payload = vec![7u8; 1024 * 1024];
    assert!(
        !super::linux_impl::run_write_with_timeout(
            &copy,
            &["--type", "text/plain"],
            &payload,
            bound
        ),
        "a wedged copy tool reports failure"
    );
    let elapsed = started.elapsed();
    // Two 100 ms bounds plus scheduling slack, far below the stubs'
    // ten-minute sleep.
    assert!(
        elapsed < Duration::from_secs(5),
        "bounded calls returned in {elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Live probe for the Linux helper wiring: writes a file list and
/// a PNG through the bundled `reims-clip-tool` (point
/// `REIMS_CLIP_TOOL` at a build, or run beside the released
/// binary), then reads them back. Ignored by default because it
/// needs a real session (X11/Xvfb natively, or Wayland with the
/// `wl-clipboard` tools the helper delegates to):
/// `REIMS_CLIP_TOOL=<path> cargo test -p reims-platform
/// linux_clipboard_tools_round_trip -- --ignored`
///
/// When no helper resolves at all the probe returns early (pass):
/// session-less `--run-ignored` CI has nothing to round-trip
/// through. The stub-helper sequence probe below needs no such
/// guard: it creates and points the override at its own stub.
#[cfg(all(target_os = "linux", test))]
#[test]
#[ignore = "needs the bundled clip helper and a session; run with --ignored"]
fn linux_clipboard_tools_round_trip() {
    // Serializes against env-mutating clipboard tests in this
    // binary: bundled_clip_tool() re-reads REIMS_CLIP_TOOL on
    // every call, so a parallel stub test pointing it at its
    // fake would silently redirect this probe's write/read.
    let _env_lock = reims_testkit::lock_for_test();
    if super::linux_impl::bundled_clip_tool().is_none() {
        return;
    }
    let paths = vec![PathBuf::from("/tmp/reims-clipboard-probe.txt")];
    assert!(super::write_clipboard_files(&paths), "write files via tool");
    assert_eq!(
        super::read_clipboard_files(),
        super::ClipboardRead::Present(paths)
    );

    let png = dib_to_png(1, 1, false, &[0, 0, 255, 255]).expect("probe png");
    assert!(super::write_clipboard_png(&png), "write png via tool");
    assert_eq!(
        super::read_clipboard_image_png(),
        super::ClipboardRead::Present(png)
    );
}

/// Stub-helper probe for the Linux sequence fingerprint: a fake
/// `reims-clip-tool` (via the `REIMS_CLIP_TOOL` override) serves a
/// targets listing plus the contents of a backing file, so the
/// probe needs no compositor. Verifies the sequence is nonzero
/// with a helper present, stable across polls of unchanged
/// content, flips when the content changes, and flips for a
/// same-length image-only swap (full-byte hashing).
/// Runs in the normal Linux test suite (no compositor needed — the
/// stub serves everything; CI's Xvfb step is harmless here):
/// `cargo test -p reims-platform
/// linux_clipboard_sequence_tracks_stub_content`
#[cfg(all(target_os = "linux", test))]
#[test]
#[expect(
    unsafe_code,
    reason = "live probe mutates env (edition 2024); expect_used is allowed in tests by clippy.toml, so it needs no expectation"
)]
fn linux_clipboard_sequence_tracks_stub_content() {
    // Serializes against any other env-mutating test in this
    // binary: REIMS_CLIP_TOOL is process-global.
    let _env_lock = reims_testkit::lock_for_test();
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("reims-clipboard-seq-stub-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("stub dir");
    let backing = dir.join("backing.txt");
    let paste = dir.join("reims-clip-tool");
    // The stub embeds both paths in single quotes; a temp path
    // containing a quote or newline would break the script, so
    // probe setup refuses such an environment instead of
    // generating a corrupt stub.
    let backing_text = backing.to_str().expect("utf8 stub path");
    assert!(!backing_text.contains('\'') && !backing_text.contains('\n'));

    let write_stub = |targets: &str| {
        let script = format!(
            "#!/bin/sh\n\
             for arg in \"$@\"; do\n\
             if [ \"$arg\" = \"TARGETS\" ]; then printf '%s\\n' '{targets}'; exit 0; fi\n\
             done\n\
             cat '{backing_text}'\n"
        );
        std::fs::write(&paste, script).expect("stub clip tool");
        std::fs::set_permissions(&paste, std::fs::Permissions::from_mode(0o755))
            .expect("stub executable");
    };

    let old_override = std::env::var_os("REIMS_CLIP_TOOL");
    // SAFETY: edition 2024 makes env mutation unsafe; this probe
    // holds the env lock for its whole body and restores the
    // override on return.
    #[expect(
        clippy::disallowed_methods,
        reason = "the clipboard probe needs the override in the environment; the env lock is held for the whole test"
    )]
    unsafe {
        std::env::set_var("REIMS_CLIP_TOOL", &paste);
    }

    let sequence = || super::clipboard_sequence();
    write_stub("UTF8_STRING");
    std::fs::write(&backing, b"hello").expect("backing v1");
    let first = sequence();
    assert_ne!(first, 0, "tool present must not report the 0 sentinel");
    assert_eq!(sequence(), first, "unchanged content keeps its sequence");
    std::fs::write(&backing, b"hello!").expect("backing v2");
    let changed = sequence();
    assert_ne!(changed, 0);
    assert_ne!(changed, first, "changed text must flip the sequence");

    write_stub("image/png");
    std::fs::write(&backing, b"\x89PNGaaaa").expect("image v1");
    let image_first = sequence();
    assert_ne!(image_first, 0);
    assert_ne!(image_first, changed);
    assert_eq!(sequence(), image_first);
    std::fs::write(&backing, b"\x89PNGbbbb").expect("image v2");
    assert_ne!(
        sequence(),
        image_first,
        "same-length image swap must flip the sequence"
    );

    // SAFETY: see the set_var above; the override is restored here.
    #[expect(
        clippy::disallowed_methods,
        reason = "restores the clipboard override captured above, completing the scoped override"
    )]
    unsafe {
        match old_override {
            Some(old) => std::env::set_var("REIMS_CLIP_TOOL", old),
            None => std::env::remove_var("REIMS_CLIP_TOOL"),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// --- proptest round-trips ---
//
// Generator restrictions, verified against the implementations above:
// - `text/uri-list`: the parser only accepts `file://` URIs whose part
//   after the scheme starts with `/` (or is `localhost/...`), so a
//   relative path builds a URI with a non-empty authority and is
//   skipped on parse; an empty path builds `file://` and is likewise
//   skipped. Paths must therefore be absolute. Trailing/inner spaces
//   are fine: they are percent-encoded (`%20`), so the parser's
//   `line.trim()` cannot eat them.
// - `CF_HDROP`: the wide parser stops at the first empty string (a
//   zero unit with an empty accumulator breaks the loop), so an empty
//   path truncates the list, and an embedded NUL would split a path.
//   Non-empty paths without NUL/control characters round-trip.
// Both are satisfied by absolute paths built from non-empty segments
// over an alphabet with spaces and non-ASCII characters but no path
// separators, newlines or other control characters.
fn segment_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec![
            'a', 'B', '0', ' ', '.', '-', '_', '#', '%', '~', '+', '=', 'é', 'ü', '中', '😀',
        ]),
        1..=10,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

fn absolute_paths_strategy() -> impl Strategy<Value = Vec<PathBuf>> {
    prop::collection::vec(
        prop::collection::vec(segment_strategy(), 1..=3)
            .prop_map(|segments| PathBuf::from(format!("/{}", segments.join("/")))),
        0..=3,
    )
}

proptest! {
    #[test]
    fn uri_list_round_trips_absolute_paths(paths in absolute_paths_strategy()) {
        prop_assert_eq!(parse_text_uri_list(&build_text_uri_list(&paths)), paths);
    }

    #[test]
    fn hdrop_round_trips_absolute_paths(paths in absolute_paths_strategy()) {
        prop_assert_eq!(parse_hdrop(&build_hdrop(&paths)), paths);
    }
}
