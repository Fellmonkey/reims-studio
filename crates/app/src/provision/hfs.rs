//! Minimal GPT + HFS Plus disk image builder.
//!
//! Port of `BuildHFSPlusDiskImage` from the Reims-Go reference
//! (`hfs_image.go`, TN1150 layout matching reims-util): one GPT partition
//! holding an HFS+ volume whose root directory carries the given files.
//! The Go version streams into a file with seek writes; this port builds
//! the same bytes in memory (the provision payload is a few KiB of pkg +
//! script inside a ~20 MiB image) and lets the caller publish the result
//! atomically.

use sha2::{Digest, Sha256};

use super::ProvisionError;

const SECTOR_SIZE: u64 = 512;
const BLOCK_SIZE: u64 = 4096;
const NODE_SIZE: u64 = 4096;
const CATALOG_NODE_SIZE: u64 = 2 * NODE_SIZE;
const CATALOG_NODES: u64 = 64;
const EXTENTS_NODES: u64 = 128;
const ATTRIBUTES_NODES: u64 = 64;
const FIRST_LBA: u64 = 2048;
const HFS_EPOCH_1904: u64 = 2_082_844_800;
const GPT_ENTRY_SECTORS: u64 = 32;

/// Apple's HFS Plus GPT partition type GUID
/// (48465300-0000-11AA-AA11-00306543ECAC) in on-disk mixed-endian form.
const APPLE_HFS_PLUS_GUID: [u8; 16] = [
    0x00, 0x53, 0x46, 0x48, 0x00, 0x00, 0xaa, 0x11, 0xaa, 0x11, 0x00, 0x30, 0x65, 0x43, 0xec, 0xac,
];

/// One root-level file placed into the HFS+ image.
pub(crate) struct HfsPlusFile<'a> {
    /// File name in the volume root (plain ASCII for provision files).
    pub(crate) name: &'a str,
    /// Full POSIX mode including file type, e.g. `0o100644`; zero defaults
    /// to `0o100644`.
    pub(crate) mode: u16,
    /// File contents.
    pub(crate) data: &'a [u8],
}

#[derive(Clone, Copy, Default)]
struct HfsFork {
    length: u64,
    first_block: u32,
    blocks: u32,
}

/// Builds a complete GPT + HFS+ disk image (in memory) holding `files` in
/// its root directory under the volume `label`.
///
/// # Errors
///
/// Returns [`ProvisionError`] when `files` is empty, the names cannot be
/// encoded, or the files do not fit the computed volume.
pub(crate) fn build_hfs_plus_image_bytes(
    label: &str,
    files: &[HfsPlusFile<'_>],
) -> Result<Vec<u8>, ProvisionError> {
    if files.is_empty() {
        return Err(ProvisionError::Invalid(String::from(
            "HFS+ image requires at least one file",
        )));
    }

    let mut file_blocks: u64 = 0;
    for file in files {
        let size = u64::try_from(file.data.len()).unwrap_or(u64::MAX);
        if size > 0 {
            file_blocks += size.div_ceil(BLOCK_SIZE);
        }
    }
    let meta_blocks = 1 + 4 + EXTENTS_NODES + 2 * ATTRIBUTES_NODES + 2 * CATALOG_NODES + 1;
    // Add 16 MiB headroom and align the partition size to 1 MiB.
    let mut part_bytes = (meta_blocks + file_blocks) * BLOCK_SIZE + (16 << 20);
    const ONE_MIB: u64 = 1 << 20;
    part_bytes = part_bytes.div_ceil(ONE_MIB) * ONE_MIB;
    if part_bytes < (8 << 20) {
        part_bytes = 8 << 20;
    }
    let total_blocks = u32::try_from(part_bytes / BLOCK_SIZE)
        .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?;

    let part_sectors = part_bytes / SECTOR_SIZE;
    // GPT needs backup entries (32 sectors) + backup header (1 sector) at
    // the disk end; align the disk to 1 MiB.
    let mut total_sectors = FIRST_LBA + part_sectors + 33;
    total_sectors = total_sectors.div_ceil(2048) * 2048;
    let disk_bytes = usize::try_from(total_sectors * SECTOR_SIZE)
        .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?;
    let mut image = vec![0_u8; disk_bytes];

    // Deterministic GUIDs derived from label + file names/sizes (SHA-256).
    let mut hasher = Sha256::new();
    hasher.update(label.as_bytes());
    for file in files {
        hasher.update(format!("|{}:{}", file.name, file.data.len()).as_bytes());
    }
    let seed = hasher.finalize();
    let mut disk_guid = [0_u8; 16];
    disk_guid.copy_from_slice(&seed[0..16]);
    let mut part_guid = [0_u8; 16];
    part_guid.copy_from_slice(&seed[16..32]);
    for guid in [&mut disk_guid, &mut part_guid] {
        guid[7] = (guid[7] & 0x0f) | 0x40;
        guid[8] = (guid[8] & 0x3f) | 0x80;
    }

    write_gpt(
        &mut image,
        total_sectors,
        &disk_guid,
        &part_guid,
        FIRST_LBA,
        FIRST_LBA + part_sectors - 1,
        label,
    )?;
    let part_offset = usize::try_from(FIRST_LBA * SECTOR_SIZE)
        .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?;
    let mut vol_id = [0_u8; 8];
    vol_id.copy_from_slice(&seed[0..8]);
    write_hfs_plus_volume(&mut image, part_offset, total_blocks, label, &vol_id, files)?;
    Ok(image)
}

fn write_at(image: &mut [u8], offset: usize, data: &[u8]) -> Result<(), ProvisionError> {
    let end = offset
        .checked_add(data.len())
        .ok_or_else(|| ProvisionError::Invalid(String::from("HFS+ image offset overflow")))?;
    if end > image.len() {
        return Err(ProvisionError::Invalid(String::from(
            "HFS+ image write out of bounds",
        )));
    }
    image[offset..end].copy_from_slice(data);
    Ok(())
}

fn put_u16le(target: &mut [u8], value: u16) {
    target[..2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32le(target: &mut [u8], value: u32) {
    target[..4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64le(target: &mut [u8], value: u64) {
    target[..8].copy_from_slice(&value.to_le_bytes());
}

fn put_u16be(target: &mut [u8], value: u16) {
    target[..2].copy_from_slice(&value.to_be_bytes());
}

fn put_u32be(target: &mut [u8], value: u32) {
    target[..4].copy_from_slice(&value.to_be_bytes());
}

fn put_u64be(target: &mut [u8], value: u64) {
    target[..8].copy_from_slice(&value.to_be_bytes());
}

fn utf16_units(text: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(text.len());
    for character in text.chars() {
        let mut buffer = [0_u16; 2];
        units.extend_from_slice(character.encode_utf16(&mut buffer));
    }
    units
}

fn write_gpt(
    image: &mut [u8],
    sectors: u64,
    disk_guid: &[u8; 16],
    part_guid: &[u8; 16],
    first_lba: u64,
    last_lba: u64,
    name: &str,
) -> Result<(), ProvisionError> {
    let last_sector = sectors - 1;
    let last_usable = sectors - 1 - GPT_ENTRY_SECTORS - 1;

    // Protective MBR.
    let mut mbr = [0_u8; 512];
    let entry = &mut mbr[446..462];
    entry[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
    entry[4] = 0xee;
    entry[5..8].copy_from_slice(&[0xff, 0xff, 0xff]);
    put_u32le(&mut entry[8..12], 1);
    let mbr_size = u32::try_from(sectors - 1).unwrap_or(u32::MAX);
    put_u32le(&mut entry[12..16], mbr_size);
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    write_at(image, 0, &mbr)?;

    let mut entries = vec![0_u8; 128 * 128];
    entries[0..16].copy_from_slice(&APPLE_HFS_PLUS_GUID);
    entries[16..32].copy_from_slice(part_guid);
    put_u64le(&mut entries[32..40], first_lba);
    put_u64le(&mut entries[40..48], last_lba);
    let mut name_units = utf16_units(name);
    name_units.truncate(36);
    for (index, unit) in name_units.iter().enumerate() {
        let at = 56 + 2 * index;
        put_u16le(&mut entries[at..at + 2], *unit);
    }
    let entries_crc = crc32_ieee(&entries);

    let make_header = |my_lba: u64, alt_lba: u64, entries_lba: u64| -> [u8; 512] {
        let mut header = [0_u8; 512];
        header[0..8].copy_from_slice(b"EFI PART");
        put_u32le(&mut header[8..12], 0x0001_0000);
        put_u32le(&mut header[12..16], 92);
        put_u64le(&mut header[24..32], my_lba);
        put_u64le(&mut header[32..40], alt_lba);
        put_u64le(&mut header[40..48], 2 + GPT_ENTRY_SECTORS);
        put_u64le(&mut header[48..56], last_usable);
        header[56..72].copy_from_slice(disk_guid);
        put_u64le(&mut header[72..80], entries_lba);
        put_u32le(&mut header[80..84], 128);
        put_u32le(&mut header[84..88], 128);
        put_u32le(&mut header[88..92], entries_crc);
        let crc = crc32_ieee(&header[..92]);
        put_u32le(&mut header[16..20], crc);
        header
    };

    let primary_header = make_header(1, last_sector, 2);
    let backup_entries_lba = last_sector - GPT_ENTRY_SECTORS;
    let backup_header = make_header(last_sector, 1, backup_entries_lba);

    write_at(image, 512, &primary_header)?;
    write_at(image, 2 * 512, &entries)?;
    write_at(
        image,
        usize::try_from(backup_entries_lba * SECTOR_SIZE)
            .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?,
        &entries,
    )?;
    write_at(
        image,
        usize::try_from(last_sector * SECTOR_SIZE)
            .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?,
        &backup_header,
    )?;
    Ok(())
}

fn encode_hfs_fork(fork: &HfsFork, clump: u32) -> [u8; 80] {
    let mut data = [0_u8; 80];
    put_u64be(&mut data[0..8], fork.length);
    put_u32be(&mut data[8..12], clump);
    put_u32be(&mut data[12..16], fork.blocks);
    if fork.blocks > 0 {
        put_u32be(&mut data[16..20], fork.first_block);
        put_u32be(&mut data[20..24], fork.blocks);
    }
    data
}

struct FileEntry {
    id: u32,
    name_units: Vec<u16>,
    folded_name: String,
    mode: u16,
    fork: HfsFork,
}

fn hfs_now() -> u32 {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    u32::try_from(seconds).unwrap_or(0) + u32::try_from(HFS_EPOCH_1904).unwrap_or(0)
}

fn write_hfs_plus_volume(
    image: &mut [u8],
    part_offset: usize,
    total_blocks: u32,
    label: &str,
    vol_id: &[u8; 8],
    files: &[HfsPlusFile<'_>],
) -> Result<(), ProvisionError> {
    let date = hfs_now();
    let mut next_block: u32 = 1;
    let alloc = |bytes_len: u64, next_block: &mut u32| -> Result<HfsFork, ProvisionError> {
        let blocks = u32::try_from(bytes_len.div_ceil(BLOCK_SIZE))
            .map_err(|_| ProvisionError::Invalid(String::from("HFS+ volume out of space")))?;
        let first = *next_block;
        if u64::from(first) + u64::from(blocks) >= u64::from(total_blocks) {
            return Err(ProvisionError::Invalid(String::from(
                "HFS+ volume out of space",
            )));
        }
        *next_block += blocks;
        Ok(HfsFork {
            length: bytes_len,
            first_block: first,
            blocks,
        })
    };

    let bitmap_bytes = u64::from(total_blocks).div_ceil(8).div_ceil(BLOCK_SIZE) * BLOCK_SIZE;
    let bitmap_fork = alloc(bitmap_bytes, &mut next_block)?;
    let extents_fork = alloc(EXTENTS_NODES * NODE_SIZE, &mut next_block)?;
    let attributes_fork = alloc(ATTRIBUTES_NODES * 2 * NODE_SIZE, &mut next_block)?;
    let catalog_fork = alloc(CATALOG_NODES * CATALOG_NODE_SIZE, &mut next_block)?;

    let mut entries: Vec<FileEntry> = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        let mut fork = HfsFork::default();
        if !file.data.is_empty() {
            fork = alloc(
                u64::try_from(file.data.len()).unwrap_or(u64::MAX),
                &mut next_block,
            )?;
            let offset = part_offset
                + usize::try_from(u64::from(fork.first_block) * BLOCK_SIZE).map_err(|_| {
                    ProvisionError::Invalid(String::from("HFS+ image is too large"))
                })?;
            write_at(image, offset, file.data)?;
        }
        let mode = if file.mode == 0 { 0o100644 } else { file.mode };
        let id = u32::try_from(index)
            .map_err(|_| ProvisionError::Invalid(String::from("too many HFS+ files")))?
            + 16;
        entries.push(FileEntry {
            id,
            name_units: utf16_units(file.name),
            folded_name: file.name.to_lowercase(),
            mode,
            fork,
        });
    }
    let used_blocks = next_block + 1;

    let label_units = utf16_units(label);
    let file_count = u32::try_from(files.len())
        .map_err(|_| ProvisionError::Invalid(String::from("too many HFS+ files")))?;
    let mut records: Vec<Vec<u8>> = Vec::new();
    records.push(
        [
            hfs_key(1, &label_units),
            hfs_folder_record(file_count, date),
        ]
        .concat(),
    );
    records.push([hfs_key(2, &[]), hfs_thread_record(3, 1, &label_units)].concat());

    let mut by_name: Vec<&FileEntry> = entries.iter().collect();
    by_name.sort_by(|left, right| left.folded_name.cmp(&right.folded_name));
    for entry in &by_name {
        records.push(
            [
                hfs_key(2, &entry.name_units),
                hfs_file_record(entry.id, date, entry.mode, &entry.fork),
            ]
            .concat(),
        );
    }
    for entry in &entries {
        records.push(
            [
                hfs_key(entry.id, &[]),
                hfs_thread_record(4, 2, &entry.name_units),
            ]
            .concat(),
        );
    }

    let leaf = hfs_leaf_node(
        usize::try_from(CATALOG_NODE_SIZE)
            .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?,
        &records,
    )?;
    let catalog_header = hfs_header_node(
        CATALOG_NODE_SIZE,
        u32::try_from(CATALOG_NODES).unwrap_or(u32::MAX),
        516,
        2 | 4,
        0xcf,
        u32::try_from(records.len()).unwrap_or(u32::MAX),
    );
    let catalog_offset = part_offset
        + usize::try_from(u64::from(catalog_fork.first_block) * BLOCK_SIZE)
            .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?;
    write_at(image, catalog_offset, &catalog_header)?;
    let catalog_node = usize::try_from(CATALOG_NODE_SIZE)
        .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?;
    write_at(image, catalog_offset + catalog_node, &leaf)?;

    let extents_header = hfs_header_node(
        NODE_SIZE,
        u32::try_from(EXTENTS_NODES).unwrap_or(u32::MAX),
        10,
        2,
        0,
        0,
    );
    write_at(
        image,
        part_offset
            + usize::try_from(u64::from(extents_fork.first_block) * BLOCK_SIZE)
                .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?,
        &extents_header,
    )?;
    let attributes_header = hfs_header_node(
        2 * NODE_SIZE,
        u32::try_from(ATTRIBUTES_NODES).unwrap_or(u32::MAX),
        266,
        2 | 4,
        0,
        0,
    );
    write_at(
        image,
        part_offset
            + usize::try_from(u64::from(attributes_fork.first_block) * BLOCK_SIZE)
                .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?,
        &attributes_header,
    )?;

    let bitmap_len = usize::try_from(bitmap_bytes)
        .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?;
    let mut bitmap = vec![0_u8; bitmap_len];
    for block in 0..next_block {
        let index = usize::try_from(block / 8).unwrap_or(usize::MAX);
        if let Some(byte) = bitmap.get_mut(index) {
            *byte |= 0x80_u8 >> (block % 8);
        }
    }
    let last_block = total_blocks - 1;
    if let Some(byte) = bitmap.get_mut(usize::try_from(last_block / 8).unwrap_or(usize::MAX)) {
        *byte |= 0x80_u8 >> (last_block % 8);
    }
    write_at(
        image,
        part_offset
            + usize::try_from(u64::from(bitmap_fork.first_block) * BLOCK_SIZE)
                .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?,
        &bitmap,
    )?;

    let mut volume_header = [0_u8; 512];
    volume_header[0..2].copy_from_slice(b"H+");
    put_u16be(&mut volume_header[2..4], 4);
    put_u32be(&mut volume_header[4..8], (1 << 8) | (1 << 31));
    volume_header[8..12].copy_from_slice(b"10.0");
    put_u32be(&mut volume_header[16..20], date);
    put_u32be(&mut volume_header[20..24], date);
    put_u32be(&mut volume_header[28..32], date);
    put_u32be(&mut volume_header[32..36], file_count);
    put_u32be(
        &mut volume_header[40..44],
        u32::try_from(BLOCK_SIZE).unwrap_or(0),
    );
    put_u32be(&mut volume_header[44..48], total_blocks);
    put_u32be(&mut volume_header[48..52], total_blocks - used_blocks);
    put_u32be(&mut volume_header[52..56], next_block);
    put_u32be(&mut volume_header[56..60], 65_536);
    put_u32be(&mut volume_header[60..64], 65_536);
    put_u32be(&mut volume_header[64..68], 16 + file_count);
    put_u32be(&mut volume_header[68..72], 1);
    put_u64be(&mut volume_header[72..80], 1);
    volume_header[104..112].copy_from_slice(vol_id);

    let allocation_fork = encode_hfs_fork(&bitmap_fork, u32::try_from(BLOCK_SIZE).unwrap_or(0));
    let extents_data = encode_hfs_fork(
        &extents_fork,
        u32::try_from(extents_fork.length).unwrap_or(u32::MAX),
    );
    let catalog_data = encode_hfs_fork(
        &catalog_fork,
        u32::try_from(catalog_fork.length).unwrap_or(u32::MAX),
    );
    let attributes_data = encode_hfs_fork(
        &attributes_fork,
        u32::try_from(attributes_fork.length).unwrap_or(u32::MAX),
    );
    volume_header[112..192].copy_from_slice(&allocation_fork);
    volume_header[192..272].copy_from_slice(&extents_data);
    volume_header[272..352].copy_from_slice(&catalog_data);
    volume_header[352..432].copy_from_slice(&attributes_data);

    write_at(image, part_offset + 1024, &volume_header)?;
    let part_end = part_offset
        + usize::try_from(u64::from(total_blocks) * BLOCK_SIZE)
            .map_err(|_| ProvisionError::Invalid(String::from("HFS+ image is too large")))?;
    write_at(image, part_end - 1024, &volume_header)?;
    Ok(())
}

fn hfs_header_node(
    node_size: u64,
    nodes: u32,
    max_key: u16,
    attributes: u32,
    compare: u8,
    leaf_records: u32,
) -> Vec<u8> {
    let size = usize::try_from(node_size).unwrap_or(0);
    let mut node = vec![0_u8; size];
    node[8] = 1; // kBTHeaderNode
    put_u16be(&mut node[10..12], 3);
    let mut used = 1_u32;
    if leaf_records > 0 {
        used = 2;
        put_u16be(&mut node[14..16], 1);
        put_u32be(&mut node[16..20], 1);
        put_u32be(&mut node[20..24], leaf_records);
        put_u32be(&mut node[24..28], 1);
        put_u32be(&mut node[28..32], 1);
        node[248] = 0xc0;
    } else {
        node[248] = 0x80;
    }
    put_u16be(
        &mut node[32..34],
        u16::try_from(node_size).unwrap_or(u16::MAX),
    );
    put_u16be(&mut node[34..36], max_key);
    put_u32be(&mut node[36..40], nodes);
    put_u32be(&mut node[40..44], nodes - used);
    put_u32be(
        &mut node[46..50],
        u32::try_from(u64::from(nodes) * node_size).unwrap_or(u32::MAX),
    );
    node[51] = compare;
    put_u32be(&mut node[52..56], attributes);
    for (index, offset) in [14_u16, 120, 248, u16::try_from(node_size - 8).unwrap_or(0)]
        .iter()
        .enumerate()
    {
        let at = size - 2 - 2 * index;
        put_u16be(&mut node[at..at + 2], *offset);
    }
    node
}

fn hfs_leaf_node(node_size: usize, records: &[Vec<u8>]) -> Result<Vec<u8>, ProvisionError> {
    let mut node = vec![0_u8; node_size];
    node[8] = 0xff; // kBTLeafNode
    node[9] = 1;
    put_u16be(
        &mut node[10..12],
        u16::try_from(records.len()).unwrap_or(u16::MAX),
    );
    let mut offsets: Vec<u16> = Vec::with_capacity(records.len() + 1);
    let mut at: usize = 14;
    for record in records {
        if at + record.len() + 2 * (records.len() + 1) > node_size {
            return Err(ProvisionError::Invalid(String::from(
                "HFS+ catalog records exceed one leaf node",
            )));
        }
        offsets.push(u16::try_from(at).unwrap_or(u16::MAX));
        node[at..at + record.len()].copy_from_slice(record);
        at += record.len();
    }
    offsets.push(u16::try_from(at).unwrap_or(u16::MAX));
    for (index, offset) in offsets.iter().enumerate() {
        let target = node_size - 2 - 2 * index;
        put_u16be(&mut node[target..target + 2], *offset);
    }
    Ok(node)
}

fn hfs_key(parent: u32, name_units: &[u16]) -> Vec<u8> {
    let key_len = 6 + 2 * name_units.len();
    let mut key = vec![0_u8; 8 + 2 * name_units.len()];
    put_u16be(&mut key[0..2], u16::try_from(key_len).unwrap_or(u16::MAX));
    put_u32be(&mut key[2..6], parent);
    put_u16be(
        &mut key[6..8],
        u16::try_from(name_units.len()).unwrap_or(u16::MAX),
    );
    for (index, unit) in name_units.iter().enumerate() {
        put_u16be(&mut key[8 + 2 * index..10 + 2 * index], *unit);
    }
    key
}

fn hfs_folder_record(valence: u32, date: u32) -> Vec<u8> {
    let mut record = vec![0_u8; 88];
    put_u16be(&mut record[0..2], 1);
    put_u32be(&mut record[4..8], valence);
    put_u32be(&mut record[8..12], 2);
    for index in 0..4 {
        put_u32be(&mut record[12 + 4 * index..16 + 4 * index], date);
    }
    put_u32be(&mut record[32..36], 99);
    put_u32be(&mut record[36..40], 99);
    put_u16be(&mut record[42..44], 0o40755);
    put_u32be(&mut record[44..48], 1);
    record
}

fn hfs_file_record(id: u32, date: u32, mode: u16, fork: &HfsFork) -> Vec<u8> {
    let mut record = vec![0_u8; 248];
    put_u16be(&mut record[0..2], 2);
    put_u16be(&mut record[2..4], 2); // kHFSThreadExistsMask
    put_u32be(&mut record[8..12], id);
    for index in 0..4 {
        put_u32be(&mut record[12 + 4 * index..16 + 4 * index], date);
    }
    put_u32be(&mut record[32..36], 99);
    put_u32be(&mut record[36..40], 99);
    put_u16be(&mut record[42..44], mode);
    put_u32be(&mut record[44..48], 1);
    let fork_data = encode_hfs_fork(fork, 0);
    record[88..168].copy_from_slice(&fork_data);
    record
}

fn hfs_thread_record(kind: u16, parent: u32, name_units: &[u16]) -> Vec<u8> {
    let mut record = vec![0_u8; 10 + 2 * name_units.len()];
    put_u16be(&mut record[0..2], kind);
    put_u32be(&mut record[4..8], parent);
    put_u16be(
        &mut record[8..10],
        u16::try_from(name_units.len()).unwrap_or(u16::MAX),
    );
    for (index, unit) in name_units.iter().enumerate() {
        put_u16be(&mut record[10 + 2 * index..12 + 2 * index], *unit);
    }
    record
}

/// CRC-32 (IEEE, polynomial 0xedb88320) — GPT entry/header checksums and
/// the gzip trailer in [`super::xar`].
pub(super) fn crc32_ieee(data: &[u8]) -> u32 {
    reims_core::units::crc32_ieee(data)
}

/// Locates one root file in a built GPT+HFS+ image, returning its
/// `(offset, size)` in `image`.
///
/// Walks the protective GPT header to the HFS+ partition, then its
/// catalog B-tree leaf records to the named file's data fork. Used by
/// the autoinstall worker to check which scripts a staged REIMSPROV
/// image actually carries, and by the image round-trip tests.
pub(crate) fn find_file_in_hfs_plus_image(
    image: &[u8],
    target_name: &str,
) -> Option<(usize, usize)> {
    fn u32le(data: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
    }
    fn u64le(data: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
    }
    fn u64be(data: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
    }
    fn u32be(data: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
    }
    fn u16be(data: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
    }

    let header = image.get(512..1024)?;
    if &header[0..8] != b"EFI PART" {
        return None;
    }
    let entries_lba = usize::try_from(u64le(header, 72)?).ok()?;
    let num_entries = u32le(header, 80)? as usize;
    let entry_size = u32le(header, 84)? as usize;
    if !(128..=1024).contains(&entry_size) || num_entries == 0 || num_entries > 1024 {
        return None;
    }
    let mut part_start: Option<usize> = None;
    for index in 0..num_entries {
        let at = entries_lba * 512 + index * entry_size;
        let entry = image.get(at..at + entry_size)?;
        if entry[0..16] == APPLE_HFS_PLUS_GUID {
            part_start = Some(usize::try_from(u64le(entry, 32)?).ok()? * 512);
            break;
        }
    }
    let part_start = part_start?;
    let volume = image.get(part_start + 1024..part_start + 1024 + 512)?;
    if &volume[0..2] != b"H+" {
        return None;
    }
    let block_size = u32be(volume, 40)? as usize;
    if block_size == 0 || !block_size.is_multiple_of(512) {
        return None;
    }
    let catalog_start_block = u32be(volume, 272 + 16)? as usize;
    let catalog_block_count = u32be(volume, 272 + 20)? as usize;
    if catalog_block_count == 0 {
        return None;
    }
    let catalog_base = part_start + catalog_start_block * block_size;
    let bt_header = image.get(catalog_base..catalog_base + 512)?;
    let node_size = usize::from(u16be(bt_header, 32)?);
    let first_leaf = u32be(bt_header, 24)? as usize;
    let total_nodes = u32be(bt_header, 36)? as usize;
    if node_size < 512 || first_leaf == 0 {
        return None;
    }
    let mut current = first_leaf;
    for _ in 0..total_nodes.min(4096) {
        if current == 0 {
            break;
        }
        let node_at = catalog_base + current * node_size;
        let node = image.get(node_at..node_at + node_size)?;
        let next = u32be(node, 0)? as usize;
        if node[8] != 0xff {
            break;
        }
        let num_records = usize::from(u16be(node, 10)?);
        for record_index in 0..num_records {
            let offset_at = node_size - 2 - 2 * record_index;
            let Some(record_at) = u16be(node, offset_at).map(usize::from) else {
                continue;
            };
            if record_at + 8 > node_size {
                continue;
            }
            let Some(key_len) = u16be(node, record_at).map(usize::from) else {
                continue;
            };
            if key_len < 6 || record_at + 2 + key_len > node_size {
                continue;
            }
            let Some(parent) = u32be(node, record_at + 2) else {
                continue;
            };
            let Some(name_chars) = u16be(node, record_at + 6).map(usize::from) else {
                continue;
            };
            if parent != 2 || 6 + 2 * name_chars > key_len {
                continue;
            }
            let mut units = Vec::with_capacity(name_chars);
            for index in 0..name_chars {
                units.push(u16be(node, record_at + 8 + 2 * index)?);
            }
            let name = String::from_utf16_lossy(&units);
            if !name.eq_ignore_ascii_case(target_name) {
                continue;
            }
            let mut data_at = record_at + 2 + key_len;
            if data_at % 2 != 0 {
                data_at += 1;
            }
            if data_at + 168 > node_size || u16be(node, data_at)? != 2 {
                continue;
            }
            let fork_at = data_at + 88;
            let logical_size = usize::try_from(u64be(node, fork_at)?).ok()?;
            let start_block = u32be(node, fork_at + 16)? as usize;
            return Some((part_start + start_block * block_size, logical_size));
        }
        current = next;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{HfsPlusFile, build_hfs_plus_image_bytes, crc32_ieee, find_file_in_hfs_plus_image};

    #[test]
    fn crc32_ieee_matches_known_vectors() {
        assert_eq!(crc32_ieee(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32_ieee(b""), 0);
        assert_eq!(
            crc32_ieee(b"The quick brown fox jumps over the lazy dog"),
            0x414f_a339
        );
    }

    #[test]
    fn image_headers_and_file_payloads_round_trip() {
        let files = [
            HfsPlusFile {
                name: "provision.pkg",
                mode: 0o100644,
                data: b"xar! fake package bytes",
            },
            HfsPlusFile {
                name: "provision-offline.sh",
                mode: 0o100755,
                data: b"#!/bin/sh\necho offline\n",
            },
        ];
        let image = build_hfs_plus_image_bytes("REIMSPROV", &files).expect("build image");
        // Protective MBR + primary GPT header signatures.
        assert_eq!(&image[510..512], &[0x55, 0xaa]);
        assert_eq!(&image[512..520], b"EFI PART");
        // HFS+ volume header at partition offset (2048*512) + 1024.
        let part = 2048 * 512;
        assert_eq!(&image[part + 1024..part + 1026], b"H+");

        for file in &files {
            let (offset, size) =
                find_file_in_hfs_plus_image(&image, file.name).expect("file inside image");
            assert_eq!(size, file.data.len(), "{}", file.name);
            assert_eq!(&image[offset..offset + size], file.data, "{}", file.name);
        }
        assert!(find_file_in_hfs_plus_image(&image, "missing.bin").is_none());
    }

    #[test]
    fn empty_file_list_is_rejected() {
        assert!(build_hfs_plus_image_bytes("REIMSPROV", &[]).is_err());
    }

    #[test]
    fn deterministic_guids_make_rebuilds_identical_apart_from_dates() {
        // Same inputs produce the same GPT region (dates only live in the
        // HFS+ catalog/volume headers, never in GPT).
        let files = [HfsPlusFile {
            name: "a.txt",
            mode: 0o100644,
            data: b"hello",
        }];
        let first = build_hfs_plus_image_bytes("REIMSPROV", &files).expect("first");
        let second = build_hfs_plus_image_bytes("REIMSPROV", &files).expect("second");
        assert_eq!(&first[..2048 * 512], &second[..2048 * 512]);
    }
}
