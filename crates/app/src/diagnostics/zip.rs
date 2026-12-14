//! Deterministic stored-ZIP writer and bundle assembly.
//!
//! Owns `crc32`, the hand-rolled stored archive writer, and the
//! fixed-point bundle builders that size `summary.txt` so its recorded
//! byte total matches the finished archive exactly. The entry-text
//! builders live in `super::bundle`; this module packs their entries.

use super::bundle::{
    DiagnosticsInput, ExportEntry, ZipEntry, build_rest, build_summary, findings_text,
};

const DOS_DATE_1980_01_01: u16 = 0x0021;

/// Computes the IEEE `CRC-32` used by the stored `ZIP` writer.
///
/// `crc32(b"123456789")` is `0xCBF4_3926`.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    reims_core::units::crc32_ieee(bytes)
}

/// Builds the complete diagnostics bundle as deterministic stored `ZIP`
/// bytes.
///
/// Entry order is `summary.txt`, `doctor.txt`, `findings.txt`, optional
/// `vm.json`, then each log as `logs/<name>.log`. Log bodies are limited
/// to 512 KiB by [`crate::diagnostics::tail_text`] before redaction. The summary entry count
/// and bundle byte total are computed to a fixed point so the recorded
/// total matches the returned bytes exactly.
#[allow(
    dead_code,
    reason = "pinned bundle-bytes contract; write paths use the detailed builder"
)]
pub(crate) fn build_bundle(input: &DiagnosticsInput) -> Vec<u8> {
    build_bundle_detailed(input).0
}

/// Builds the bundle and also reports its final entries (name and
/// post-processing size, in archive order). The bytes are exactly
/// [`build_bundle`]'s — this only surfaces the entries the finished
/// archive was written from, filtered the way [`zip_store`] filters them.
#[allow(
    dead_code,
    reason = "pinned detailed-entries contract; the write path reads entries from the shared builder"
)]
pub(crate) fn build_bundle_detailed(input: &DiagnosticsInput) -> (Vec<u8>, Vec<ExportEntry>) {
    let (zip, entries) = build_bundle_with_entries(input);
    let infos = entry_infos(&entries);
    (zip, infos)
}

/// The [`ExportEntry`] metadata of the entries [`zip_store`] would write:
/// storable entries only, capped at the format's entry count.
pub(super) fn entry_infos(entries: &[ZipEntry]) -> Vec<ExportEntry> {
    entries
        .iter()
        .filter(|entry| is_storable_entry(entry))
        .take(usize::from(u16::MAX))
        .map(|entry| ExportEntry {
            name: entry.name.clone(),
            size: u64::try_from(entry.body.len()).unwrap_or(u64::MAX),
        })
        .collect()
}

/// The shared builder behind [`build_bundle`] and
/// [`build_bundle_detailed`]: returns the finished archive bytes together
/// with the final entries (summary first) they were written from.
pub(super) fn build_bundle_with_entries(input: &DiagnosticsInput) -> (Vec<u8>, Vec<ZipEntry>) {
    // The log-signature findings are identical for every entry and every
    // fixed-point iteration: compute their text once here and pass it
    // into both builders instead of re-scanning the logs per entry.
    let findings_text = findings_text(input);
    let mut bundle_bytes = 0usize;
    let mut zip = Vec::new();
    let mut entries: Vec<ZipEntry> = Vec::new();
    for _ in 0..10 {
        let rest = build_rest(input, &findings_text);
        let accepted_rest = rest.iter().filter(|entry| is_storable_entry(entry)).count();
        let entry_count = (accepted_rest + 1).min(usize::from(u16::MAX));
        let summary = build_summary(input, entry_count, bundle_bytes, &findings_text);
        entries = Vec::with_capacity(entry_count);
        entries.push(summary);
        entries.extend(rest);
        zip = zip_store(&entries);
        if zip.len() == bundle_bytes {
            break;
        }
        bundle_bytes = zip.len();
    }
    (zip, entries)
}

/// Packs entries as a deterministic stored (uncompressed) `ZIP` archive.
///
/// Local headers, the central directory, and the end record are written
/// directly. The DOS timestamp is fixed at `1980-01-01 00:00`, the version
/// fields are `20`, external attributes are `0o644 << 16`, and no data
/// descriptors are emitted. Entries longer than `u32::MAX`, with names
/// longer than `u16::MAX`, or beyond the representable entry count are
/// skipped. The same entry sequence always produces the same bytes.
///
/// This writer is hand-rolled deliberately, not an oversight: bundles are
/// stored-only and bounded far below ZIP64 limits, the output must be
/// byte-identical across runs (and across dependency updates), and the
/// format surface needed here is ~70 lines pinned by tests — including an
/// independent parser in the test module, so reader and writer cannot
/// share a blind spot. Pulling in an archive crate would add its version
/// churn and feature tree (compression backends included by default) for
/// no behavioral gain at this size. Revisit only if bundles ever need
/// compression or ZIP64.
pub(crate) fn zip_store(entries: &[ZipEntry]) -> Vec<u8> {
    let mut prepared = Vec::new();
    for entry in entries {
        let Ok(size) = u32::try_from(entry.body.len()) else {
            continue;
        };
        if !is_storable_entry(entry) || prepared.len() >= usize::from(u16::MAX) {
            continue;
        }
        prepared.push(PreparedEntry {
            entry,
            size,
            crc: crc32(&entry.body),
        });
    }

    let mut output = Vec::new();
    let mut offsets = Vec::with_capacity(prepared.len());
    for item in &prepared {
        let name_len = u16::try_from(item.entry.name.len()).unwrap_or(u16::MAX);
        offsets.push(u32::try_from(output.len()).unwrap_or(u32::MAX));
        push_u32(&mut output, 0x0403_4B50);
        push_u16(&mut output, 20);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, DOS_DATE_1980_01_01);
        push_u32(&mut output, item.crc);
        push_u32(&mut output, item.size);
        push_u32(&mut output, item.size);
        push_u16(&mut output, name_len);
        push_u16(&mut output, 0);
        output.extend_from_slice(item.entry.name.as_bytes());
        output.extend_from_slice(&item.entry.body);
    }

    let central_offset = output.len();
    for (item, offset) in prepared.iter().zip(offsets.iter()) {
        let name_len = u16::try_from(item.entry.name.len()).unwrap_or(u16::MAX);
        push_u32(&mut output, 0x0201_4B50);
        push_u16(&mut output, 20);
        push_u16(&mut output, 20);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, DOS_DATE_1980_01_01);
        push_u32(&mut output, item.crc);
        push_u32(&mut output, item.size);
        push_u32(&mut output, item.size);
        push_u16(&mut output, name_len);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u32(&mut output, 0o644u32 << 16);
        push_u32(&mut output, *offset);
        output.extend_from_slice(item.entry.name.as_bytes());
    }
    let central_size = output.len() - central_offset;

    let entry_count = u16::try_from(prepared.len()).unwrap_or(u16::MAX);
    push_u32(&mut output, 0x0605_4B50);
    push_u16(&mut output, 0);
    push_u16(&mut output, 0);
    push_u16(&mut output, entry_count);
    push_u16(&mut output, entry_count);
    push_u32(&mut output, u32::try_from(central_size).unwrap_or(u32::MAX));
    push_u32(
        &mut output,
        u32::try_from(central_offset).unwrap_or(u32::MAX),
    );
    push_u16(&mut output, 0);
    output
}

struct PreparedEntry<'a> {
    entry: &'a ZipEntry,
    size: u32,
    crc: u32,
}

fn is_storable_entry(entry: &ZipEntry) -> bool {
    u32::try_from(entry.body.len()).is_ok() && u16::try_from(entry.name.len()).is_ok()
}

fn push_u16(output: &mut Vec<u8>, value: u16) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn flip_separators(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '/' => '\\',
            '\\' => '/',
            other => other,
        })
        .collect()
}
