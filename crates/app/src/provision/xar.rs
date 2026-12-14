//! Apple flat-package (`provision.pkg`) builder: XAR archive wrapping a
//! Distribution file, PackageInfo and a gzipped CPIO Scripts archive.
//!
//! Port of `buildDistributionPkg` / `buildXARArchive` /
//! `buildGzippedODCCPIO` from the Reims-Go reference (`xar_pkg.go`), with
//! one adaptation: the std library has no compression or SHA-1 and the
//! dependency list for this phase only gains `sha2`, so the small
//! primitives are implemented here directly — SHA-1 (XAR checksums),
//! Adler-32 (zlib trailer), CRC-32 (gzip trailer, shared with
//! [`super::hfs`]) and DEFLATE *stored* blocks. Stored blocks are a valid
//! zlib/gzip stream; the TOC and Scripts payloads are KiB-sized, so
//! skipping real compression costs nothing measurable.

use super::ProvisionError;

/// Builds the Distribution flat package carrying `postinstall` as its
/// Scripts member (the Go `buildDistributionPkg` without guest tools;
/// guest-tools bundling arrives with the wiring increment).
///
/// # Errors
///
/// Returns [`ProvisionError`] only on internal size overflow — the inputs
/// are in-memory strings and the archive layout is fixed-size-field safe
/// for any plausible script.
pub(crate) fn build_distribution_pkg(postinstall: &str) -> Result<Vec<u8>, ProvisionError> {
    let entries = [CpioEntry {
        name: "./postinstall",
        mode: 0o100755,
        data: postinstall.as_bytes(),
    }];
    let scripts_gz = build_gzipped_odc_cpio(&entries)?;

    // Identifiers/format strings mirror the Go reference verbatim so the
    // package macOS `installer` sees is byte-identical in structure.
    let distribution_xml = b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
        <installer-gui-script minSpecVersion=\"2\">\n    \
        <options customize=\"never\" require-scripts=\"false\" hostArchitectures=\"x86_64,arm64\"/>\n    \
        <choices-outline>\n        \
            <line choice=\"default\">\n            \
                <line choice=\"org.reimsgo.provision\"/>\n        \
            </line>\n    \
        </choices-outline>\n    \
        <choice id=\"default\"/>\n    \
        <choice id=\"org.reimsgo.provision\" visible=\"false\">\n        \
            <pkg-ref id=\"org.reimsgo.provision\"/>\n    \
        </choice>\n    \
        <pkg-ref id=\"org.reimsgo.provision\" version=\"1.0.0\" onConclusion=\"none\">#reims-provision.pkg</pkg-ref>\n\
        </installer-gui-script>\n";
    let package_info_xml = b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
        <pkg-info format-version=\"2\" identifier=\"org.reimsgo.provision\" version=\"1.0.0\" install-location=\"/\" auth=\"root\">\n    \
        <scripts>\n        \
            <postinstall file=\"./postinstall\"/>\n    \
        </scripts>\n\
        </pkg-info>\n";

    build_xar_archive(distribution_xml, package_info_xml, &scripts_gz)
}

struct CpioEntry<'a> {
    name: &'a str,
    mode: u32,
    data: &'a [u8],
}

/// Packs entries into a gzip-compressed POSIX.1-1988 odc ("070707") CPIO
/// archive, matching Apple's pkgbuild Scripts format.
fn build_gzipped_odc_cpio(entries: &[CpioEntry<'_>]) -> Result<Vec<u8>, ProvisionError> {
    let now = unix_now_seconds();
    let mut raw: Vec<u8> = Vec::new();
    let mut write_entry = |ino: u32, mode: u32, nlink: u32, name: &str, data: &[u8]| {
        let mut name_bytes = name.as_bytes().to_vec();
        name_bytes.push(0);
        // 76-byte ASCII octal odc header: magic(6) dev(6) ino(6) mode(6)
        // uid(6) gid(6) nlink(6) rdev(6) mtime(11) namesize(6) filesize(11).
        let header = format!(
            "070707{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:011o}{:06o}{:011o}",
            0,
            ino,
            mode,
            0,
            0,
            nlink,
            0,
            now,
            name_bytes.len(),
            data.len()
        );
        raw.extend_from_slice(header.as_bytes());
        raw.extend_from_slice(&name_bytes);
        raw.extend_from_slice(data);
    };
    for (index, entry) in entries.iter().enumerate() {
        let nlink = if entry.mode & 0o170000 == 0o040000 {
            2
        } else {
            1
        };
        let ino = u32::try_from(index + 1).unwrap_or(u32::MAX);
        write_entry(ino, entry.mode, nlink, entry.name, entry.data);
    }
    write_entry(0, 0, 1, "TRAILER!!!", &[]);

    Ok(gzip_stored(&raw))
}

/// Writes a valid XAR v1 flat package with SHA-1 TOC & file checksums.
fn build_xar_archive(
    distribution_xml: &[u8],
    package_info_xml: &[u8],
    scripts_gz: &[u8],
) -> Result<Vec<u8>, ProvisionError> {
    // Heap layout: [0..20) SHA-1 of the compressed TOC (patched in last),
    // then Distribution, PackageInfo, Scripts stored verbatim.
    const CHECKSUM_SIZE: usize = 20;
    let mut heap: Vec<u8> = vec![0_u8; CHECKSUM_SIZE];

    struct StoredFile {
        offset: usize,
        size: usize,
        sha1_hex: String,
    }
    let mut append_heap = |data: &[u8]| {
        let offset = heap.len();
        heap.extend_from_slice(data);
        let digest = sha1_digest(data);
        StoredFile {
            offset,
            size: data.len(),
            sha1_hex: reims_core::units::hex_lower(&digest),
        }
    };
    let distribution_file = append_heap(distribution_xml);
    let package_info_file = append_heap(package_info_xml);
    let scripts_file = append_heap(scripts_gz);

    let now = format_unix_utc(unix_now_seconds());
    let file_entry_xml = |id: u32, name: &str, file: &StoredFile| -> String {
        format!(
            "<file id=\"{id}\"><name>{name}</name><type>file</type><mode>0644</mode>\
             <uid>0</uid><gid>0</gid><user>root</user><group>wheel</group>\
             <ctime>{now}</ctime><mtime>{now}</mtime><atime>{now}</atime>\
             <data><length>{}</length><offset>{}</offset><size>{}</size>\
             <encoding style=\"application/octet-stream\"/>\
             <extracted-checksum style=\"sha1\">{}</extracted-checksum>\
             <archived-checksum style=\"sha1\">{}</archived-checksum></data></file>",
            file.size, file.offset, file.size, file.sha1_hex, file.sha1_hex
        )
    };

    let toc_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <xar><toc><creation-time>{now}</creation-time>\
        <checksum style=\"sha1\"><offset>0</offset><size>{CHECKSUM_SIZE}</size></checksum>\
        {}<file id=\"2\"><name>reims-provision.pkg</name><type>directory</type><mode>0755</mode>\
        <uid>0</uid><gid>0</gid><user>root</user><group>wheel</group>\
        <ctime>{now}</ctime><mtime>{now}</mtime><atime>{now}</atime>\
        {}{}</file></toc></xar>",
        file_entry_xml(1, "Distribution", &distribution_file),
        file_entry_xml(3, "PackageInfo", &package_info_file),
        file_entry_xml(4, "Scripts", &scripts_file),
    );

    let compressed_toc = zlib_stored(toc_xml.as_bytes());
    let toc_checksum = sha1_digest(&compressed_toc);
    heap[0..CHECKSUM_SIZE].copy_from_slice(&toc_checksum);

    let mut out: Vec<u8> = Vec::with_capacity(28 + compressed_toc.len() + heap.len());
    let mut header = [0_u8; 28];
    header[0..4].copy_from_slice(b"xar!");
    header[4..6].copy_from_slice(&28_u16.to_be_bytes());
    header[6..8].copy_from_slice(&1_u16.to_be_bytes());
    header[8..16].copy_from_slice(
        &u64::try_from(compressed_toc.len())
            .unwrap_or(u64::MAX)
            .to_be_bytes(),
    );
    header[16..24].copy_from_slice(
        &u64::try_from(toc_xml.len())
            .unwrap_or(u64::MAX)
            .to_be_bytes(),
    );
    header[24..28].copy_from_slice(&1_u32.to_be_bytes()); // SHA-1
    out.extend_from_slice(&header);
    out.extend_from_slice(&compressed_toc);
    out.extend_from_slice(&heap);
    Ok(out)
}

/// DEFLATE stored (uncompressed) blocks: byte-aligned
/// `[BFINAL byte][LEN u16 LE][NLEN][data…]` chunks of ≤65,535 bytes.
fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> =
        Vec::with_capacity(data.len() + 5 * (data.len() / usize::from(u16::MAX) + 1));
    if data.is_empty() {
        out.push(1);
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&u16::MAX.to_le_bytes());
        return out;
    }
    let mut chunks = data.chunks(usize::from(u16::MAX)).peekable();
    while let Some(chunk) = chunks.next() {
        let is_last = chunks.peek().is_none();
        out.push(u8::from(is_last));
        let len = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

/// zlib stream (RFC 1950) wrapping [`deflate_stored`]: 0x78 0x9C header,
/// Adler-32 big-endian trailer.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78_u8, 0x9c];
    out.extend_from_slice(&deflate_stored(data));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

/// gzip stream (RFC 1952) wrapping [`deflate_stored`]: fixed 10-byte
/// header (mtime 0, OS 255 unknown), CRC-32 + input size trailer.
fn gzip_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f_u8, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    out.extend_from_slice(&deflate_stored(data));
    out.extend_from_slice(&reims_core::units::crc32_ieee(data).to_le_bytes());
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes());
    out
}

/// Adler-32 (RFC 1950) — the zlib trailer checksum.
fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let (mut a, mut b) = (1_u32, 0_u32);
    for chunk in data.chunks(5_552) {
        for &byte in chunk {
            a = (a + u32::from(byte)) % MOD;
            b = (b + a) % MOD;
        }
    }
    (b << 16) | a
}

/// SHA-1 (FIPS 180-1) — XAR stores SHA-1 checksums for the TOC and every
/// heap file; the algorithm is small enough to implement directly.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let bit_len = u64::try_from(data.len()).unwrap_or(0).wrapping_mul(8);
    let mut padded: Vec<u8> = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (
        0x6745_2301_u32,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    );
    for block in padded.as_chunks::<64>().0 {
        let mut w = [0_u32; 80];
        for (index, word) in w.iter_mut().enumerate().take(16) {
            let at = index * 4;
            *word = u32::from_be_bytes([block[at], block[at + 1], block[at + 2], block[at + 3]]);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (index, &word) in w.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut digest = [0_u8; 20];
    digest[0..4].copy_from_slice(&h0.to_be_bytes());
    digest[4..8].copy_from_slice(&h1.to_be_bytes());
    digest[8..12].copy_from_slice(&h2.to_be_bytes());
    digest[12..16].copy_from_slice(&h3.to_be_bytes());
    digest[16..20].copy_from_slice(&h4.to_be_bytes());
    digest
}

fn unix_now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Formats a Unix timestamp as `YYYY-MM-DDTHH:MM:SSZ` (UTC), the XAR
/// ctime/mtime shape, via the shared day/civil-date split in
/// [`reims_core::units`] (the same conversion the suspend labels use).
fn format_unix_utc(total_seconds: u64) -> String {
    let (days, seconds_of_day) = reims_core::units::split_unix(total_seconds);
    let (year, month, day) = reims_core::units::civil_from_days(days);
    let (hour, minute, second) = (
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60,
    );
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::{adler32, build_distribution_pkg, format_unix_utc, sha1_digest, zlib_stored};
    use crate::provision::hfs::crc32_ieee;

    fn hex(bytes: &[u8]) -> String {
        reims_core::units::hex_lower(bytes)
    }

    #[test]
    fn sha1_matches_fips_vectors() {
        assert_eq!(
            hex(&sha1_digest(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex(&sha1_digest(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&sha1_digest(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn adler32_matches_known_value() {
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
        assert_eq!(adler32(b""), 1);
    }

    #[test]
    fn unix_utc_formatting_is_exact() {
        assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        // Leap day: 2024-02-29T12:34:56Z.
        assert_eq!(format_unix_utc(1_709_210_096), "2024-02-29T12:34:56Z");
    }

    /// Independent stored-block zlib reader for tests: parses the
    /// `[header][LEN/NLEN blocks][adler]` stream back and verifies the
    /// Adler-32 against a straightforward recomputation.
    fn inflate_stored_zlib(stream: &[u8]) -> Vec<u8> {
        assert_eq!(&stream[0..2], &[0x78, 0x9c]);
        let mut out: Vec<u8> = Vec::new();
        let mut at = 2;
        loop {
            let header = stream[at];
            at += 1;
            assert_eq!(header & 0xfe, 0, "stored block type bits must be 00");
            let len = u16::from_le_bytes([stream[at], stream[at + 1]]);
            let nlen = u16::from_le_bytes([stream[at + 2], stream[at + 3]]);
            at += 4;
            assert_eq!(len, !nlen);
            let end = at + usize::from(len);
            out.extend_from_slice(&stream[at..end]);
            at = end;
            if header & 1 != 0 {
                break;
            }
        }
        let stored_adler =
            u32::from_be_bytes(stream[at..at + 4].try_into().expect("adler trailer"));
        assert_eq!(stored_adler, adler32(&out));
        assert_eq!(at + 4, stream.len());
        out
    }

    fn inflate_stored_gzip(stream: &[u8]) -> Vec<u8> {
        assert_eq!(&stream[0..3], &[0x1f, 0x8b, 8]);
        let mut out: Vec<u8> = Vec::new();
        let mut at = 10;
        loop {
            let header = stream[at];
            at += 1;
            let len = u16::from_le_bytes([stream[at], stream[at + 1]]);
            let nlen = u16::from_le_bytes([stream[at + 2], stream[at + 3]]);
            at += 4;
            assert_eq!(len, !nlen);
            let end = at + usize::from(len);
            out.extend_from_slice(&stream[at..end]);
            at = end;
            if header & 1 != 0 {
                break;
            }
        }
        let stored_crc = u32::from_le_bytes(stream[at..at + 4].try_into().expect("gzip crc"));
        assert_eq!(stored_crc, crc32_ieee(&out));
        let stored_size = u32::from_le_bytes(stream[at + 4..at + 8].try_into().expect("gzip size"));
        assert_eq!(usize::try_from(stored_size).expect("size"), out.len());
        out
    }

    /// Minimal odc CPIO reader (port of the Go test helper).
    fn parse_odc_cpio(raw: &[u8]) -> std::collections::HashMap<String, Vec<u8>> {
        fn octal(field: &[u8]) -> usize {
            let text = std::str::from_utf8(field).expect("octal field");
            usize::from_str_radix(text.trim(), 8).expect("octal digits")
        }
        let mut out = std::collections::HashMap::new();
        let mut at = 0_usize;
        while at + 76 <= raw.len() {
            assert_eq!(&raw[at..at + 6], b"070707", "odc magic at {at}");
            let name_len = octal(&raw[at + 59..at + 65]);
            let file_len = octal(&raw[at + 65..at + 76]);
            at += 76;
            let name = String::from_utf8_lossy(&raw[at..at + name_len])
                .trim_end_matches('\0')
                .to_owned();
            at += name_len;
            let data = raw[at..at + file_len].to_vec();
            at += file_len;
            if name == "TRAILER!!!" {
                break;
            }
            out.insert(name, data);
        }
        out
    }

    /// Finds `<name>…</name>`'s enclosing file entry segment in the TOC
    /// and returns its heap (offset, length).
    fn heap_slice_for(toc: &str, name: &str) -> (usize, usize) {
        let marker = format!("<name>{name}</name>");
        let start = toc.find(&marker).expect("toc entry");
        let segment = &toc[start..];
        let parse_usize = |tag: &str| -> usize {
            let open = segment.find(tag).expect("tag") + tag.len();
            let close = segment[open..].find('<').expect("tag close") + open;
            segment[open..close].parse().expect("numeric field")
        };
        (parse_usize("<offset>"), parse_usize("<length>"))
    }

    #[test]
    fn distribution_pkg_structure_and_postinstall() {
        let postinstall = "#!/bin/sh\necho provision\n";
        let pkg = build_distribution_pkg(postinstall).expect("build pkg");
        assert_eq!(&pkg[0..4], b"xar!");
        let header_size = usize::from(u16::from_be_bytes([pkg[4], pkg[5]]));
        let toc_comp_len = usize::try_from(u64::from_be_bytes(
            pkg[8..16].try_into().expect("toc length"),
        ))
        .expect("toc length fits");
        let toc_uncomp_len = usize::try_from(u64::from_be_bytes(
            pkg[16..24].try_into().expect("toc length"),
        ))
        .expect("toc length fits");
        assert_eq!(header_size, 28);

        let compressed_toc = &pkg[header_size..header_size + toc_comp_len];
        let heap = &pkg[header_size + toc_comp_len..];
        // TOC SHA-1 stored at heap[0..20].
        assert_eq!(&heap[0..20], &sha1_digest(compressed_toc));

        let toc = inflate_stored_zlib(compressed_toc);
        assert_eq!(toc.len(), toc_uncomp_len);
        let toc = String::from_utf8(toc).expect("toc utf8");
        assert!(toc.contains("<name>reims-provision.pkg</name>"), "{toc}");

        // Distribution + PackageInfo live verbatim in the heap.
        let (dist_off, dist_len) = heap_slice_for(&toc, "Distribution");
        let distribution =
            std::str::from_utf8(&heap[dist_off..dist_off + dist_len]).expect("distribution utf8");
        assert!(
            distribution.contains("#reims-provision.pkg"),
            "{distribution}"
        );
        let (info_off, info_len) = heap_slice_for(&toc, "PackageInfo");
        let package_info =
            std::str::from_utf8(&heap[info_off..info_off + info_len]).expect("packageinfo utf8");
        assert!(package_info.contains("postinstall file=\"./postinstall\""));

        // Scripts: gzipped odc CPIO with ./postinstall.
        let (scripts_off, scripts_len) = heap_slice_for(&toc, "Scripts");
        let scripts_gz = &heap[scripts_off..scripts_off + scripts_len];
        let cpio_raw = inflate_stored_gzip(scripts_gz);
        let entries = parse_odc_cpio(&cpio_raw);
        let stored = entries.get("./postinstall").expect("./postinstall entry");
        assert_eq!(stored, postinstall.as_bytes());
    }

    #[test]
    fn zlib_stored_round_trip_via_independent_reader() {
        // 200_000 bytes forces multiple stored blocks.
        let data: Vec<u8> = (0..200_000_u32)
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect();
        let stream = zlib_stored(&data);
        assert_eq!(inflate_stored_zlib(&stream), data);
        assert_eq!(inflate_stored_zlib(&zlib_stored(b"")), Vec::<u8>::new());
    }
}
