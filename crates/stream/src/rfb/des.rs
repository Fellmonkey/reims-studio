//! Single DES (FIPS 46-3) for VNC Authentication (RFC 6143 §7.2.2).
//!
//! VNC Authentication encrypts the 16-byte challenge as two independent DES
//! ECB blocks using the first eight password bytes padded with zeros, with
//! every key byte bit-reversed (QEMU `vnc_munge_des_rfb_key`). Only the
//! encryption direction is needed; no other cipher is implemented.
//!
//! The DES tables below are the standard FIPS 46-3 permutation and S-box
//! definitions.

const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];

const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];

const E: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];

const P: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];

const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];

const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52,
    31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];

const SHIFTS: [u8; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

const SBOX: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1,
        13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

fn permute<const N: usize>(bits: &[u8], table: &[u8; N]) -> [u8; N] {
    let mut out = [0u8; N];
    for (slot, &index) in out.iter_mut().zip(table) {
        let source = usize::from(index).saturating_sub(1);
        *slot = bits.get(source).copied().unwrap_or(0);
    }
    out
}

fn bytes_to_bits(input: &[u8; 8]) -> [u8; 64] {
    let mut bits = [0u8; 64];
    for (&byte, chunk) in input.iter().zip(bits.as_chunks_mut::<8>().0.iter_mut()) {
        for (bit_index, slot) in chunk.iter_mut().enumerate() {
            *slot = (byte >> (7 - bit_index)) & 1;
        }
    }
    bits
}

fn bits_to_bytes(bits: &[u8; 64]) -> [u8; 8] {
    let mut out = [0u8; 8];
    for (byte, chunk) in out.iter_mut().zip(bits.as_chunks::<8>().0.iter()) {
        let mut value = 0u8;
        for &bit in chunk {
            value = (value << 1) | (bit & 1);
        }
        *byte = value;
    }
    out
}

fn rotate_left_28(bits: &mut [u8; 28], shift: u8) {
    let shift = usize::from(shift) % 28;
    let mut rotated = [0u8; 28];
    for (index, slot) in rotated.iter_mut().enumerate() {
        *slot = bits[(index + shift) % 28];
    }
    *bits = rotated;
}

fn key_schedule(key: &[u8; 8]) -> [[u8; 48]; 16] {
    let key_bits = bytes_to_bits(key);
    let pc1 = permute(&key_bits, &PC1);
    let mut c = [0u8; 28];
    let mut d = [0u8; 28];
    c.copy_from_slice(&pc1[..28]);
    d.copy_from_slice(&pc1[28..]);
    let mut subkeys = [[0u8; 48]; 16];
    for (&shift, slot) in SHIFTS.iter().zip(subkeys.iter_mut()) {
        rotate_left_28(&mut c, shift);
        rotate_left_28(&mut d, shift);
        let mut cd = [0u8; 56];
        cd[..28].copy_from_slice(&c);
        cd[28..].copy_from_slice(&d);
        *slot = permute(&cd, &PC2);
    }
    subkeys
}

/// Encrypts one 8-byte block with single DES.
pub(super) fn encrypt_block(key: &[u8; 8], block: &[u8; 8]) -> [u8; 8] {
    let subkeys = key_schedule(key);
    let block_bits = bytes_to_bits(block);
    let ip = permute(&block_bits, &IP);
    let mut left = [0u8; 32];
    let mut right = [0u8; 32];
    left.copy_from_slice(&ip[..32]);
    right.copy_from_slice(&ip[32..]);
    for subkey in &subkeys {
        let expanded = permute(&right, &E);
        let mut mixed = [0u8; 48];
        for (slot, (&expanded_bit, &subkey_bit)) in
            mixed.iter_mut().zip(expanded.iter().zip(subkey.iter()))
        {
            *slot = expanded_bit ^ subkey_bit;
        }
        let mut substituted = [0u8; 32];
        for (box_index, chunk) in mixed.as_chunks::<6>().0.iter().enumerate() {
            let row = (chunk[0] << 1) | chunk[5];
            let col = (chunk[1] << 3) | (chunk[2] << 2) | (chunk[3] << 1) | chunk[4];
            let value = SBOX[box_index]
                .get(usize::from(row * 16 + col))
                .copied()
                .unwrap_or(0);
            let bits = [
                (value >> 3) & 1,
                (value >> 2) & 1,
                (value >> 1) & 1,
                value & 1,
            ];
            if let Some(destination) = substituted.get_mut(box_index * 4..box_index * 4 + 4) {
                destination.copy_from_slice(&bits);
            }
        }
        let f = permute(&substituted, &P);
        let mut next_right = [0u8; 32];
        for (slot, (&left_bit, &f_bit)) in next_right.iter_mut().zip(left.iter().zip(f.iter())) {
            *slot = left_bit ^ f_bit;
        }
        left = right;
        right = next_right;
    }
    let mut preoutput = [0u8; 64];
    preoutput[..32].copy_from_slice(&right);
    preoutput[32..].copy_from_slice(&left);
    let fp = permute(&preoutput, &FP);
    bits_to_bytes(&fp)
}

/// Builds the 8-byte DES key from a VNC password: the first eight bytes,
/// zero-padded, with every byte bit-reversed.
pub(super) fn vnc_key(password: &str) -> [u8; 8] {
    let mut key = [0u8; 8];
    for (slot, &byte) in key.iter_mut().zip(password.as_bytes()) {
        *slot = byte.reverse_bits();
    }
    key
}

/// Computes the 16-byte VNC Authentication response for `challenge`.
pub(super) fn vnc_response(password: &str, challenge: &[u8; 16]) -> [u8; 16] {
    let key = vnc_key(password);
    let mut first = [0u8; 8];
    let mut second = [0u8; 8];
    first.copy_from_slice(&challenge[..8]);
    second.copy_from_slice(&challenge[8..]);
    let encrypted_first = encrypt_block(&key, &first);
    let encrypted_second = encrypt_block(&key, &second);
    let mut response = [0u8; 16];
    response[..8].copy_from_slice(&encrypted_first);
    response[8..].copy_from_slice(&encrypted_second);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn des_matches_fips_known_answer() {
        let key = [0x13, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1];
        let block = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        assert_eq!(
            encrypt_block(&key, &block),
            [0x85, 0xE8, 0x13, 0x54, 0x0F, 0x0A, 0xB4, 0x05]
        );
    }

    #[test]
    fn vnc_auth_matches_fixture_known_answer() {
        assert_eq!(
            vnc_key("reims123"),
            [0x4E, 0xA6, 0x96, 0xB6, 0xCE, 0x8C, 0x4C, 0xCC]
        );
        let challenge: [u8; 16] = core::array::from_fn(|index| u8::try_from(index).unwrap_or(0));
        assert_eq!(
            vnc_response("reims123", &challenge),
            [
                0x46, 0x1B, 0x44, 0xF1, 0x20, 0x47, 0xD5, 0x11, 0x8C, 0xDA, 0x7F, 0x85, 0x6F, 0x93,
                0x24, 0xEB
            ]
        );
    }

    #[test]
    fn vnc_key_pads_short_password_with_zeros() {
        assert_eq!(vnc_key("ab"), [0x86, 0x46, 0, 0, 0, 0, 0, 0]);
        assert_eq!(vnc_key(""), [0; 8]);
        assert_eq!(vnc_key("123456789"), vnc_key("12345678"));
    }
}
