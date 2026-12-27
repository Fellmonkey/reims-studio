//! Pure-Rust Mach-O / universal header parser for architecture checks.
//!
//! The guest's `/usr/bin/lipo` is an `xcrun` shim on a clean macOS install
//! (the real tool exists only with Command Line Tools), so architecture
//! detection reads the Mach-O headers itself: thin 32/64-bit images in
//! both byte orders and FAT/FAT_64 universal wrappers. Only the header
//! prefix is inspected; the executable is never loaded whole.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Mach-O 64-bit magic (`MH_MAGIC_64`, host order).
const MH_MAGIC_64: u32 = 0xFEED_FACF;
/// Byte-swapped 64-bit magic stored big-endian on disk.
const MH_CIGAM_64: u32 = 0xCFFA_EDFE;
/// Mach-O 32-bit magic (`MH_MAGIC`).
const MH_MAGIC: u32 = 0xFEED_FACE;
/// Byte-swapped 32-bit magic stored big-endian on disk.
const MH_CIGAM: u32 = 0xCEFA_EDFE;
/// Universal (FAT) magic, always big-endian on disk.
const FAT_MAGIC: u32 = 0xCAFE_BABE;
/// Universal 64-bit (FAT_64) magic, always big-endian on disk.
const FAT_MAGIC_64: u32 = 0xCAFE_BABF;
/// `CPU_TYPE_X86_64`.
pub const CPU_TYPE_X86_64: u32 = 0x0100_0007;
/// `CPU_TYPE_ARM64` (also used by `arm64e` with a subtype).
pub const CPU_TYPE_ARM64: u32 = 0x0100_000C;
/// Maximum header prefix read from one executable (FAT_64 with 32 slices).
pub const MAX_MACHO_HEADER_BYTES: usize = 8 + 32 * 32;

/// Canonicalizes an architecture set: maps known CPU types to protocol
/// names, removes duplicates and sorts (`["arm64", "x86_64"]`).
#[must_use]
pub fn canonicalize_archs(archs: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = archs
        .into_iter()
        .filter(|arch| arch == "arm64" || arch == "x86_64")
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Maps one `cputype` value to its protocol architecture name.
fn arch_from_cputype(cputype: u32) -> Option<&'static str> {
    match cputype {
        CPU_TYPE_X86_64 => Some("x86_64"),
        CPU_TYPE_ARM64 => Some("arm64"),
        _ => None,
    }
}

fn be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn push_arch(archs: &mut Vec<String>, cputype: u32) {
    if let Some(arch) = arch_from_cputype(cputype) {
        archs.push(arch.to_owned());
    }
}

/// Parses a Mach-O/FAT header prefix and returns the canonical sorted
/// architecture list. An unreadable, truncated or non-Mach-O prefix
/// yields an empty list.
#[must_use]
pub fn parse_macho_archs(bytes: &[u8]) -> Vec<String> {
    let Some(magic) = be_u32(bytes, 0) else {
        return Vec::new();
    };
    let mut archs = Vec::new();
    match magic {
        MH_MAGIC_64 | MH_MAGIC => {
            if let Some(cputype) = be_u32(bytes, 4) {
                push_arch(&mut archs, cputype);
            }
        }
        MH_CIGAM_64 | MH_CIGAM => {
            if let Some(cputype) = le_u32(bytes, 4) {
                push_arch(&mut archs, cputype);
            }
        }
        FAT_MAGIC | FAT_MAGIC_64 => {
            let Some(count) = be_u32(bytes, 4) else {
                return Vec::new();
            };
            if count == 0 || count > 32 {
                return Vec::new();
            }
            let (entry_size, stride) = if magic == FAT_MAGIC {
                (20_usize, 5_usize)
            } else {
                (32_usize, 5_usize)
            };
            let count_usize = count as usize;
            let Some(table_end) = count_usize
                .checked_mul(entry_size)
                .and_then(|size| size.checked_add(8))
            else {
                return Vec::new();
            };
            if bytes.len() < table_end {
                return Vec::new();
            }
            for index in 0..count_usize {
                let entry = 8 + index * entry_size;
                if let Some(cputype) = be_u32(bytes, entry) {
                    push_arch(&mut archs, cputype);
                }
            }
            let _ = stride;
        }
        _ => {}
    }
    canonicalize_archs(archs)
}

/// Parses `lipo -archs` output (`x86_64 arm64e`) into the canonical
/// architecture list.
#[must_use]
pub fn parse_lipo_archs(output: &str) -> Vec<String> {
    let mut archs = Vec::new();
    for token in output.split_whitespace() {
        match token {
            "x86_64" | "x86_64h" => archs.push(String::from("x86_64")),
            "arm64" | "arm64e" => archs.push(String::from("arm64")),
            _ => {}
        }
    }
    canonicalize_archs(archs)
}

/// Whether a canonical architecture list contains an `x86_64` slice.
#[must_use]
pub fn has_x86_64(archs: &[String]) -> bool {
    archs.iter().any(|arch| arch == "x86_64")
}

/// The guest architecture name reported to the host.
#[must_use]
pub fn guest_arch() -> &'static str {
    "x86_64"
}

/// Reads at most [`MAX_MACHO_HEADER_BYTES`] from `path` and parses them.
///
/// # Errors
///
/// Returns the file-read error when the header cannot be opened or read.
pub fn read_archs_from_file(path: &Path) -> Result<Vec<String>, std::io::Error> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0_u8; MAX_MACHO_HEADER_BYTES];
    let mut filled = 0;
    while filled < buffer.len() {
        let read = file.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buffer.truncate(filled);
    Ok(parse_macho_archs(&buffer))
}
