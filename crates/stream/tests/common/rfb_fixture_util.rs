//! Helpers shared by the RFB fixture assertions.

use reims_stream::rfb::RfbError;
use serde_json::Value;

pub fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

pub fn vnc_munged_key_hex(password: &str) -> String {
    let mut key = [0u8; 8];
    for (slot, &byte) in key.iter_mut().zip(password.as_bytes()) {
        *slot = byte.reverse_bits();
    }
    hex_lower(&key)
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = u64::try_from(data.len()).unwrap_or(u64::MAX) * 8;
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.as_chunks::<64>().0.iter() {
        let mut w = [0u32; 64];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

pub fn detail_u64(detail: &Value, key: &str) -> u64 {
    detail
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("missing numeric detail `{key}` in {detail}"))
}

pub fn detail_u16(detail: &Value, key: &str) -> u16 {
    let value = detail_u64(detail, key);
    u16::try_from(value).unwrap_or_else(|_| panic!("detail `{key}` out of range: {value}"))
}

pub fn require_detail<'a>(detail: Option<&'a Value>, variant: &str) -> &'a Value {
    detail.unwrap_or_else(|| panic!("missing detail for {variant}"))
}

pub fn require_str<'a>(value: &'a Value, what: &str) -> &'a str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{what} is not a string: {value}"))
}

pub fn require_u64(value: &Value, what: &str) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("{what} is not an unsigned integer: {value}"))
}

pub fn require_i64(value: &Value, what: &str) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| panic!("{what} is not an integer: {value}"))
}

pub fn assert_error_matches(error: &RfbError, expected_name: &str, detail: Option<&Value>) {
    let variant = match error {
        RfbError::UnsupportedVersion(_) => "UnsupportedVersion",
        RfbError::SecurityFailure(_) => "SecurityFailure",
        RfbError::UnsupportedSecurityTypes(_) => "UnsupportedSecurityTypes",
        RfbError::PasswordRequired => "PasswordRequired",
        RfbError::AuthUnavailable => "AuthUnavailable",
        RfbError::AuthFailed(_) => "AuthFailed",
        RfbError::UnsupportedPixelFormat => "UnsupportedPixelFormat",
        RfbError::UnsupportedEncoding(_) => "UnsupportedEncoding",
        RfbError::InvalidRect { .. } => "InvalidRect",
        RfbError::TooManyRects(_) => "TooManyRects",
        RfbError::FramebufferTooLarge { .. } => "FramebufferTooLarge",
        RfbError::ServerNameTooLong(_) => "ServerNameTooLong",
        RfbError::CursorTooLarge { .. } => "CursorTooLarge",
        RfbError::InvalidCursor(_) => "InvalidCursor",
        RfbError::BadScreenLayout(_) => "BadScreenLayout",
        RfbError::UnsupportedServerMessage(_) => "UnsupportedServerMessage",
        RfbError::Limit(_) => "Limit",
    };
    assert_eq!(variant, expected_name, "error={error:?}");
    match error {
        RfbError::UnsupportedVersion(banner) => {
            let actual = String::from_utf8_lossy(banner).replace('\n', "\\n");
            if let Some(detail) = detail {
                assert_eq!(
                    actual,
                    require_str(detail, "banner detail"),
                    "banner detail"
                );
            }
        }
        RfbError::SecurityFailure(reason) => {
            if let Some(detail) = detail {
                assert_eq!(reason, require_str(detail, "security failure detail"));
            }
        }
        RfbError::UnsupportedSecurityTypes(types) => {
            let detail = require_detail(detail, "UnsupportedSecurityTypes");
            let expected: Vec<u8> = serde_json::from_value(detail.clone())
                .unwrap_or_else(|error| panic!("bad security type detail: {error}"));
            assert_eq!(types, &expected);
        }
        RfbError::PasswordRequired | RfbError::AuthUnavailable => {}
        RfbError::AuthFailed(reason) => {
            if let Some(detail) = detail {
                assert_eq!(reason.as_deref(), detail.as_str());
            }
        }
        RfbError::UnsupportedPixelFormat => {}
        RfbError::UnsupportedEncoding(encoding) => {
            let detail = require_detail(detail, "UnsupportedEncoding");
            assert_eq!(i64::from(*encoding), require_i64(detail, "encoding detail"));
        }
        RfbError::InvalidRect { x, y, w, h } => {
            let detail = require_detail(detail, "InvalidRect");
            assert_eq!(*x, detail_u16(detail, "x"));
            assert_eq!(*y, detail_u16(detail, "y"));
            assert_eq!(*w, detail_u16(detail, "w"));
            assert_eq!(*h, detail_u16(detail, "h"));
        }
        RfbError::TooManyRects(count) => {
            let detail = require_detail(detail, "TooManyRects");
            assert_eq!(u64::from(*count), require_u64(detail, "rect count detail"));
        }
        RfbError::FramebufferTooLarge { width, height } => {
            let detail = require_detail(detail, "FramebufferTooLarge");
            assert_eq!(*width, detail_u16(detail, "width"));
            assert_eq!(*height, detail_u16(detail, "height"));
        }
        RfbError::ServerNameTooLong(length) => {
            let detail = require_detail(detail, "ServerNameTooLong");
            assert_eq!(
                u64::from(*length),
                require_u64(detail, "server name length detail")
            );
        }
        RfbError::CursorTooLarge { width, height } => {
            let detail = require_detail(detail, "CursorTooLarge");
            assert_eq!(*width, detail_u16(detail, "width"));
            assert_eq!(*height, detail_u16(detail, "height"));
        }
        RfbError::InvalidCursor(reason) => {
            if let Some(detail) = detail {
                assert_eq!(*reason, require_str(detail, "cursor detail"));
            }
        }
        RfbError::BadScreenLayout(reason) => {
            if let Some(detail) = detail {
                assert_eq!(*reason, require_str(detail, "screen layout detail"));
            }
        }
        RfbError::UnsupportedServerMessage(message_type) => {
            let detail = require_detail(detail, "UnsupportedServerMessage");
            assert_eq!(
                u64::from(*message_type),
                require_u64(detail, "message type detail")
            );
        }
        RfbError::Limit(kind) => {
            if let Some(detail) = detail {
                assert_eq!(*kind, require_str(detail, "limit detail"));
            }
        }
    }
}
