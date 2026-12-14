//! macOS `SALTED-SHA512-PBKDF2` ShadowHashData derivation.
//!
//! Port of `shadow_hash.go` from the Reims-Go reference: PBKDF2-HMAC-SHA512
//! (40,000 iterations, 32-byte random salt, 128-byte entropy) encoded as the
//! exact Apple `bplist00` binary property list. The plaintext password is
//! only ever used in memory here; nothing in this module writes it anywhere.

use sha2::{Digest, Sha512};

use super::{PBKDF2_ITERATIONS, ProvisionError};

/// Derives the ShadowHashData binary plist for `password` with a fresh
/// random salt (the Go `deriveMacOSShadowHashBPlist` at the standard
/// iteration count).
///
/// # Errors
///
/// Returns [`ProvisionError`] if the derived entropy or the iteration count
/// cannot be encoded (not reachable for the built-in parameters).
pub(crate) fn derive_shadow_hash_bplist(password: &str) -> Result<Vec<u8>, ProvisionError> {
    let salt: [u8; 32] = rand::random();
    let entropy = pbkdf2_hmac_sha512(password.as_bytes(), &salt, PBKDF2_ITERATIONS, 128)?;
    encode_shadow_hash_bplist(&entropy, &salt, PBKDF2_ITERATIONS)
}

/// Encodes the exact Apple `bplist00` binary property list for
/// `{"SALTED-SHA512-PBKDF2": {"entropy": <data>, "iterations": <int>,
/// "salt": <data>}}` (9 objects, 2-byte offsets, 1-byte object refs).
///
/// # Errors
///
/// Returns [`ProvisionError`] when the entropy is not 128 bytes, the salt is
/// not 32 bytes, or the iteration count is outside `1..=0x7fff_ffff`.
pub(crate) fn encode_shadow_hash_bplist(
    entropy: &[u8],
    salt: &[u8],
    iterations: u32,
) -> Result<Vec<u8>, ProvisionError> {
    if entropy.len() != 128 {
        return Err(ProvisionError::Invalid(format!(
            "invalid entropy length {} (want 128)",
            entropy.len()
        )));
    }
    if salt.len() != 32 {
        return Err(ProvisionError::Invalid(format!(
            "invalid salt length {} (want 32)",
            salt.len()
        )));
    }
    if iterations == 0 || iterations > 0x7fff_ffff {
        return Err(ProvisionError::Invalid(format!(
            "invalid PBKDF2 iterations {iterations}"
        )));
    }

    let mut buf: Vec<u8> = Vec::with_capacity(8 + 3 + 21 + 7 + 8 + 130 + 9 + 135 + 8 + 18 + 32);
    buf.extend_from_slice(b"bplist00");
    let mut offsets = [0_u16; 9];

    fn current_offset(buf: &[u8]) -> u16 {
        u16::try_from(buf.len()).unwrap_or(u16::MAX)
    }

    fn write_counted(buf: &mut Vec<u8>, base: u8, count: usize) {
        if count < 15 {
            buf.push(base | u8::try_from(count).unwrap_or(0x0f));
            return;
        }
        buf.push(base | 0x0f);
        match u32::try_from(count) {
            Ok(value) if value <= 0xff => {
                buf.push(0x10);
                buf.push(u8::try_from(value).unwrap_or(0xff));
            }
            Ok(value) if value <= 0xffff => {
                buf.push(0x11);
                buf.extend_from_slice(&u16::try_from(value).unwrap_or(0xffff).to_be_bytes());
            }
            Ok(value) => {
                buf.push(0x12);
                buf.extend_from_slice(&value.to_be_bytes());
            }
            Err(_) => {
                buf.push(0x12);
                buf.extend_from_slice(&u32::MAX.to_be_bytes());
            }
        }
    }

    // Object 0: root dict { obj[1]: obj[2] }
    offsets[0] = current_offset(&buf);
    buf.extend_from_slice(&[0xd1, 1, 2]);

    // Object 1: "SALTED-SHA512-PBKDF2"
    offsets[1] = current_offset(&buf);
    write_counted(&mut buf, 0x50, 20);
    buf.extend_from_slice(b"SALTED-SHA512-PBKDF2");

    // Object 2: inner dict { obj[3]: obj[4], obj[5]: obj[6], obj[7]: obj[8] }
    offsets[2] = current_offset(&buf);
    buf.extend_from_slice(&[0xd3, 3, 5, 7, 4, 6, 8]);

    // Object 3 & 4: "entropy" -> 128-byte data
    offsets[3] = current_offset(&buf);
    write_counted(&mut buf, 0x50, 7);
    buf.extend_from_slice(b"entropy");
    offsets[4] = current_offset(&buf);
    write_counted(&mut buf, 0x40, entropy.len());
    buf.extend_from_slice(entropy);

    // Object 5 & 6: "iterations" -> 4-byte unsigned big-endian int
    offsets[5] = current_offset(&buf);
    write_counted(&mut buf, 0x50, 10);
    buf.extend_from_slice(b"iterations");
    offsets[6] = current_offset(&buf);
    buf.push(0x12);
    buf.extend_from_slice(&iterations.to_be_bytes());

    // Object 7 & 8: "salt" -> 32-byte data
    offsets[7] = current_offset(&buf);
    write_counted(&mut buf, 0x50, 4);
    buf.extend_from_slice(b"salt");
    offsets[8] = current_offset(&buf);
    write_counted(&mut buf, 0x40, salt.len());
    buf.extend_from_slice(salt);

    let offset_table_offset = u64::try_from(buf.len()).unwrap_or(u64::MAX);
    for offset in offsets {
        buf.extend_from_slice(&offset.to_be_bytes());
    }

    // 32-byte bplist00 trailer (offsetIntSize=2, objectRefSize=1,
    // numObjects=9, topObject=0, offsetTableOffset).
    let mut trailer = [0_u8; 32];
    trailer[6] = 2;
    trailer[7] = 1;
    trailer[8..16].copy_from_slice(&9_u64.to_be_bytes());
    trailer[16..24].copy_from_slice(&0_u64.to_be_bytes());
    trailer[24..32].copy_from_slice(&offset_table_offset.to_be_bytes());
    buf.extend_from_slice(&trailer);
    Ok(buf)
}

/// A fresh uppercase version-4 UUID (the Go `newUpperUUIDv4`).
pub(crate) fn new_upper_uuid_v4() -> String {
    let mut bytes: [u8; 16] = rand::random();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = |slice: &[u8]| reims_core::units::hex_lower(slice).to_ascii_uppercase();
    format!(
        "{}-{}-{}-{}-{}",
        hex(&bytes[0..4]),
        hex(&bytes[4..6]),
        hex(&bytes[6..8]),
        hex(&bytes[8..10]),
        hex(&bytes[10..16])
    )
}

/// Standard base64 (RFC 4648, padded) — the std library has no base64, and
/// the provision script needs it for the ShadowHashData blob.
pub(crate) fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let mut triple = [0_u8; 3];
        triple[..chunk.len()].copy_from_slice(chunk);
        let value = u32::from(triple[0]) << 16 | u32::from(triple[1]) << 8 | u32::from(triple[2]);
        let sextet = |shift: u32| usize::try_from((value >> shift) & 0x3f).unwrap_or(0);
        out.push(char::from(ALPHABET[sextet(18)]));
        out.push(char::from(ALPHABET[sextet(12)]));
        out.push(if chunk.len() > 1 {
            char::from(ALPHABET[sextet(6)])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(ALPHABET[sextet(0)])
        } else {
            '='
        });
    }
    out
}

/// Minimal HMAC-SHA512 over [`sha2`] (block size 128 bytes), written out
/// because the workspace dependency list carries no `hmac` crate.
fn hmac_sha512(key: &[u8], message: &[u8]) -> [u8; 64] {
    const BLOCK_SIZE: usize = 128;
    let mut key_block = [0_u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let digest = Sha512::digest(key);
        key_block[..64].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha512::new();
    let mut pad = [0_u8; BLOCK_SIZE];
    for (index, byte) in key_block.iter().enumerate() {
        pad[index] = byte ^ 0x36;
    }
    inner.update(pad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha512::new();
    for (index, byte) in key_block.iter().enumerate() {
        pad[index] = byte ^ 0x5c;
    }
    outer.update(pad);
    outer.update(inner_digest);
    outer.finalize().into()
}

/// PBKDF2-HMAC-SHA512 (RFC 2898) generating `derived_len` bytes.
///
/// # Errors
///
/// Returns [`ProvisionError`] when `iterations` is zero or above
/// `0x7fff_ffff`, or the output length does not fit in 32-bit blocks.
pub(crate) fn pbkdf2_hmac_sha512(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    derived_len: usize,
) -> Result<Vec<u8>, ProvisionError> {
    if iterations == 0 || iterations > 0x7fff_ffff {
        return Err(ProvisionError::Invalid(format!(
            "invalid PBKDF2 iterations {iterations}"
        )));
    }
    let blocks = derived_len.div_ceil(64);
    if blocks > 0x7fff_ffff {
        return Err(ProvisionError::Invalid(format!(
            "invalid PBKDF2 derived length {derived_len}"
        )));
    }
    let mut derived = Vec::with_capacity(blocks * 64);
    for block in 1..=blocks {
        let mut block_input = Vec::with_capacity(salt.len() + 4);
        block_input.extend_from_slice(salt);
        block_input.extend_from_slice(&u32::try_from(block).unwrap_or(0).to_be_bytes());
        let mut u = hmac_sha512(password, &block_input);
        let mut t = u;
        for _ in 1..iterations {
            u = hmac_sha512(password, &u);
            for (t_byte, u_byte) in t.iter_mut().zip(u.iter()) {
                *t_byte ^= u_byte;
            }
        }
        derived.extend_from_slice(&t);
    }
    derived.truncate(derived_len);
    Ok(derived)
}

#[cfg(test)]
mod tests {
    use super::{
        base64_encode, derive_shadow_hash_bplist, encode_shadow_hash_bplist, hmac_sha512,
        new_upper_uuid_v4, pbkdf2_hmac_sha512,
    };

    fn hex(bytes: &[u8]) -> String {
        reims_core::units::hex_lower(bytes)
    }

    #[test]
    fn hmac_sha512_matches_rfc4231_vectors() {
        // RFC 4231 test case 1 (key 0x0b * 20) and case 2 (key "Jefe").
        assert_eq!(
            hex(&hmac_sha512(&[0x0b_u8; 20], b"Hi There")),
            "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854"
        );
        assert_eq!(
            hex(&hmac_sha512(b"Jefe", b"what do ya want for nothing?")),
            "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737"
        );
    }

    #[test]
    fn pbkdf2_hmac_sha512_matches_published_vectors() {
        // password / salt, dkLen 64 — cross-checked with Python hashlib.
        for (iterations, expected) in [
            (
                1_u32,
                "867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252c02d470a285a0501bad999bfe943c08f050235d7d68b1da55e63f73b60a57fce",
            ),
            (
                2,
                "e1d9c16aa681708a45f5c7c4e215ceb66e011a2e9f0040713f18aefdb866d53cf76cab2868a39b9f7840edce4fef5a82be67335c77a6068e04112754f27ccf4e",
            ),
            (
                4096,
                "d197b1b33db0143e018b12f3d1d1479e6cdebdcc97c5c0f87f6902e072f457b5143f30602641b3d55cd335988cb36b84376060ecd532e039b742a239434af2d5",
            ),
        ] {
            let derived = pbkdf2_hmac_sha512(b"password", b"salt", iterations, 64).expect("pbkdf2");
            assert_eq!(hex(&derived), expected, "iterations {iterations}");
        }
        // A longer derived key spans two blocks; its first block is the
        // 64-byte vector above.
        let long = pbkdf2_hmac_sha512(b"password", b"salt", 1, 128).expect("pbkdf2 long");
        assert_eq!(long.len(), 128);
        let derived64 = pbkdf2_hmac_sha512(b"password", b"salt", 1, 64).expect("pbkdf2");
        assert_eq!(hex(&long[..64]), hex(&derived64));
    }

    #[test]
    fn pbkdf2_rejects_non_positive_iterations() {
        assert!(pbkdf2_hmac_sha512(b"password", b"salt", 0, 64).is_err());
        assert!(pbkdf2_hmac_sha512(b"password", b"salt", 0x8000_0000, 64).is_err());
    }

    /// Reads a counted bplist string/data object at `pos` (port of the
    /// Go test helper): checks the marker type, then returns the payload.
    fn read_counted(raw: &[u8], pos: usize, want_type: u8) -> Vec<u8> {
        let marker = raw[pos];
        assert_eq!(marker & 0xf0, want_type, "marker at {pos}");
        let mut count = usize::from(marker & 0x0f);
        let mut cursor = pos + 1;
        if count == 0x0f {
            match raw[cursor] {
                0x10 => {
                    count = usize::from(raw[cursor + 1]);
                    cursor += 2;
                }
                0x11 => {
                    count = usize::from(u16::from_be_bytes([raw[cursor + 1], raw[cursor + 2]]));
                    cursor += 3;
                }
                other => panic!("unexpected length int marker {other:#x}"),
            }
        }
        raw[cursor..cursor + count].to_vec()
    }

    #[test]
    fn shadow_bplist_round_trip_and_no_plaintext() {
        const SECRET: &str = "S3cretP@ssw0rd!";
        let raw = derive_shadow_hash_bplist(SECRET).expect("derive shadow hash");
        assert!(!raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
        assert!(!hex(&raw).contains(&hex(SECRET.as_bytes())));
        assert_eq!(&raw[..8], b"bplist00");

        let trailer = &raw[raw.len() - 32..];
        assert_eq!(trailer[6], 2, "offsetIntSize");
        assert_eq!(trailer[7], 1, "objectRefSize");
        let num_objects = u64::from_be_bytes(trailer[8..16].try_into().expect("trailer"));
        let top_object = u64::from_be_bytes(trailer[16..24].try_into().expect("trailer"));
        let offset_table = usize::try_from(u64::from_be_bytes(
            trailer[24..32].try_into().expect("trailer"),
        ))
        .expect("offset table fits");
        assert_eq!((num_objects, top_object), (9, 0));
        let offsets: Vec<usize> = (0..num_objects)
            .map(|index| {
                let at = offset_table + usize::try_from(index).expect("index") * 2;
                usize::from(u16::from_be_bytes([raw[at], raw[at + 1]]))
            })
            .collect();

        assert_eq!(
            read_counted(&raw, offsets[1], 0x50),
            b"SALTED-SHA512-PBKDF2"
        );
        assert_eq!(read_counted(&raw, offsets[3], 0x50), b"entropy");
        let entropy = read_counted(&raw, offsets[4], 0x40);
        assert_eq!(entropy.len(), 128);
        assert_eq!(read_counted(&raw, offsets[5], 0x50), b"iterations");
        assert_eq!(raw[offsets[6]], 0x12);
        let iterations = u32::from_be_bytes(
            raw[offsets[6] + 1..offsets[6] + 5]
                .try_into()
                .expect("iterations"),
        );
        assert_eq!(iterations, 40_000);
        assert_eq!(read_counted(&raw, offsets[7], 0x50), b"salt");
        let salt = read_counted(&raw, offsets[8], 0x40);
        assert_eq!(salt.len(), 32);

        // Re-deriving with the extracted salt reproduces the entropy.
        let want = pbkdf2_hmac_sha512(SECRET.as_bytes(), &salt, iterations, 128).expect("rederive");
        assert_eq!(entropy, want);
    }

    #[test]
    fn encode_shadow_hash_rejects_bad_shapes() {
        let entropy = vec![0_u8; 128];
        let salt = vec![0_u8; 32];
        assert!(encode_shadow_hash_bplist(&entropy[..127], &salt, 40_000).is_err());
        assert!(encode_shadow_hash_bplist(&entropy, &salt[..31], 40_000).is_err());
        assert!(encode_shadow_hash_bplist(&entropy, &salt, 0).is_err());
        assert!(encode_shadow_hash_bplist(&entropy, &salt, 0x8000_0000).is_err());
        assert!(encode_shadow_hash_bplist(&entropy, &salt, 40_000).is_ok());
    }

    #[test]
    fn upper_uuid_v4_shape() {
        for _ in 0..16 {
            let uuid = new_upper_uuid_v4();
            assert_eq!(uuid.len(), 36);
            let chars: Vec<char> = uuid.chars().collect();
            assert_eq!(
                [chars[8], chars[13], chars[18], chars[23]],
                ['-', '-', '-', '-']
            );
            assert_eq!(chars[14], '4', "version nibble in {uuid}");
            assert!(
                ['8', '9', 'A', 'B'].contains(&chars[19]),
                "variant nibble in {uuid}"
            );
            assert!(
                uuid.chars()
                    .all(|c| c == '-' || c.is_ascii_hexdigit() && !c.is_ascii_lowercase()),
                "uppercase hex only in {uuid}"
            );
        }
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (input, expected) in [
            (b"" as &[u8], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(input), expected, "input {input:?}");
        }
    }
}
