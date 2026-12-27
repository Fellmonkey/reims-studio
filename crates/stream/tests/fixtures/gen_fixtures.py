#!/usr/bin/env python3
"""Deterministic generator for the reims-stream contract fixtures.

Everything here is plain Python 3 standard library.  Re-run from any directory:

    python crates/stream/tests/fixtures/gen_fixtures.py

It rewrites the binary fixtures in this directory (rfb_*.bin, invalid/*.bin,
incomplete/*.bin) and rfb_cases.json.  wingeom.ndjson is hand-written and is
only validated here.

Provenance
----------
No captured VNC traffic is included yet: the live 5 s RFB capture from the
pinned engine is deferred until a dedicated engine/VNC probe works.
These files are synthetic, built from RFC 6143 (RFB 3.8) and QEMU's documented
wire behaviour (ui/vnc.h, ui/vnc.c, ui/cursor.c):

  * security types None (1) and VNC Authentication (2, single DES-ECB with a
    bit-reversed 8-byte password key, computed by the pure-Python DES below);
  * ServerInit with 32 bpp / 24 depth / little-endian BGRX pixel format;
  * Raw (0) rectangles, DesktopSize (-223), ExtendedDesktopSize (-308),
    RichCursor (-239), AlphaCursor (-314);
  * Bell (2) and ServerCutText (3).

The test password "reims123" and the challenge bytes are fixture literals, not
secrets.  Licensed under the repository's Apache-2.0.
"""

from __future__ import annotations

import hashlib
import json
import random
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent

# --------------------------------------------------------------------------
# DES (FIPS 46-3), single block, pure Python.  Only used to compute the VNC
# auth challenge response for the fixture and to self-check with the classic
# KAT before writing anything.
# --------------------------------------------------------------------------

IP = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4,
    62, 54, 46, 38, 30, 22, 14, 6, 64, 56, 48, 40, 32, 24, 16, 8,
    57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3,
    61, 53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
]
FP = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31,
    38, 6, 46, 14, 54, 22, 62, 30, 37, 5, 45, 13, 53, 21, 61, 29,
    36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
]
E = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13,
    14, 15, 16, 17, 16, 17, 18, 19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25,
    26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
]
P = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10,
    2, 8, 24, 14, 32, 27, 3, 9, 19, 13, 30, 6, 22, 11, 4, 25,
]
PC1 = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2,
    59, 51, 43, 35, 27, 19, 11, 3, 60, 52, 44, 36,
    63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6,
    61, 53, 45, 37, 29, 21, 13, 5, 28, 20, 12, 4,
]
PC2 = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4,
    26, 8, 16, 7, 27, 20, 13, 2, 41, 52, 31, 37, 47, 55, 30, 40,
    51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
]
SHIFTS = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1]
SBOX = [
    [14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7,
     0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8,
     4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0,
     15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13],
    [15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10,
     3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1, 10, 6, 9, 11, 5,
     0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15,
     13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9],
    [10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8,
     13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1,
     13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7,
     1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12],
    [7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15,
     13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9,
     10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4,
     3, 15, 0, 6, 10, 1, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14],
    [2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9,
     14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6,
     4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14,
     11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3],
    [12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11,
     10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8,
     9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6,
     4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13],
    [4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1,
     13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6,
     1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2,
     6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12],
    [13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7,
     1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2,
     7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8,
     2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11],
]


def _bytes_to_bits(data: bytes) -> list[int]:
    bits: list[int] = []
    for byte in data:
        for shift in range(7, -1, -1):
            bits.append((byte >> shift) & 1)
    return bits


def _bits_to_bytes(bits: list[int]) -> bytes:
    out = bytearray()
    for i in range(0, len(bits), 8):
        value = 0
        for bit in bits[i:i + 8]:
            value = (value << 1) | bit
        out.append(value)
    return bytes(out)


def _permute(bits: list[int], table: list[int]) -> list[int]:
    return [bits[index - 1] for index in table]


def des_encrypt_block(key8: bytes, block8: bytes) -> bytes:
    """One DES-ECB block encryption (64-bit key, 64-bit block)."""
    assert len(key8) == 8 and len(block8) == 8
    key_bits = _permute(_bytes_to_bits(key8), PC1)
    c, d = key_bits[:28], key_bits[28:]
    subkeys: list[list[int]] = []
    for shift in SHIFTS:
        c = c[shift:] + c[:shift]
        d = d[shift:] + d[:shift]
        subkeys.append(_permute(c + d, PC2))
    bits = _permute(_bytes_to_bits(block8), IP)
    left, right = bits[:32], bits[32:]
    for subkey in subkeys:
        expanded = _permute(right, E)
        mixed = [a ^ b for a, b in zip(expanded, subkey)]
        substituted: list[int] = []
        for box in range(8):
            chunk = mixed[box * 6:(box + 1) * 6]
            row = (chunk[0] << 1) | chunk[5]
            col = (chunk[1] << 3) | (chunk[2] << 2) | (chunk[3] << 1) | chunk[4]
            value = SBOX[box][row * 16 + col]
            substituted.extend([(value >> 3) & 1, (value >> 2) & 1, (value >> 1) & 1, value & 1])
        f = _permute(substituted, P)
        left, right = right, [a ^ b for a, b in zip(left, f)]
    return _bits_to_bytes(_permute(right + left, FP))


def bit_reverse8(byte: int) -> int:
    out = 0
    for i in range(8):
        out = (out << 1) | ((byte >> i) & 1)
    return out


def vnc_munge_key(password: bytes) -> bytes:
    raw = password[:8].ljust(8, b"\x00")
    return bytes(bit_reverse8(b) for b in raw)


def vnc_response(password: str, challenge: bytes) -> bytes:
    key = vnc_munge_key(password.encode("latin-1"))
    assert len(challenge) == 16
    return des_encrypt_block(key, challenge[:8]) + des_encrypt_block(key, challenge[8:16])


def _self_check_des() -> None:
    # Classic FIPS 46-3 known-answer vector.
    kat = des_encrypt_block(
        bytes.fromhex("133457799BBCDFF1"), bytes.fromhex("0123456789ABCDEF")
    )
    assert kat.hex().upper() == "85E813540F0AB405", kat.hex()
    # VNC key munging: bit-reverse every password byte (QEMU vnc_munge_des_rfb_key).
    assert vnc_munge_key(b"reims123") == bytes(bit_reverse8(b) for b in b"reims123")


# --------------------------------------------------------------------------
# RFB 3.8 wire builders (server -> client bytes only; client bytes are the
# expected outgoing stream recorded in rfb_cases.json).
# --------------------------------------------------------------------------

BANNER = b"RFB 003.008\n"
VNC_PASSWORD = "reims123"
VNC_CHALLENGE = bytes(range(16))  # 00 01 02 ... 0f, a fixture literal
VNC_RESPONSE = vnc_response(VNC_PASSWORD, VNC_CHALLENGE)

PIXEL_FORMAT_BGRX = bytes(
    [32, 24, 0, 1] + [0, 255, 0, 255, 0, 255] + [16, 8, 0] + [0, 0, 0]
)
SET_PIXEL_FORMAT = b"\x00\x00\x00\x00" + PIXEL_FORMAT_BGRX
ENCODINGS = [0, -223, -308, -314, -239]
SET_ENCODINGS = struct.pack(">BxH", 2, len(ENCODINGS)) + b"".join(
    struct.pack(">i", enc) for enc in ENCODINGS
)
assert len(SET_PIXEL_FORMAT) == 20 and len(SET_ENCODINGS) == 24

ENC_RAW = 0
ENC_DESKTOP_SIZE = -223
ENC_EXT_DESKTOP_SIZE = -308
ENC_RICH_CURSOR = -239
ENC_ALPHA_CURSOR = -314


def be16(value: int) -> bytes:
    return struct.pack(">H", value)


def be32(value: int) -> bytes:
    return struct.pack(">I", value)


def s32(value: int) -> bytes:
    return struct.pack(">i", value)


def server_init(width: int, height: int, name: bytes) -> bytes:
    return be16(width) + be16(height) + PIXEL_FORMAT_BGRX + be32(len(name)) + name


def security_list(types: list[int]) -> bytes:
    return bytes([len(types)] + types)


def security_result_ok() -> bytes:
    return be32(0)


def security_result_fail(reason: bytes, with_reason: bool = True) -> bytes:
    out = be32(1)
    if with_reason:
        out += be32(len(reason)) + reason
    return out


def rect_header(x: int, y: int, w: int, h: int, encoding: int) -> bytes:
    return struct.pack(">HHHHi", x, y, w, h, encoding)


def fb_update(rects: list[bytes]) -> bytes:
    return b"\x00\x00" + be16(len(rects)) + b"".join(rects)


def fur(incremental: bool, width: int, height: int) -> bytes:
    """FramebufferUpdateRequest: type, incremental, x, y, width, height (10 bytes)."""
    return bytes([3, 1 if incremental else 0]) + be16(0) + be16(0) + be16(width) + be16(height)


def bell() -> bytes:
    return b"\x02"


def server_cut_text(text: bytes) -> bytes:
    return b"\x03\x00\x00\x00" + be32(len(text)) + text


def pixel(x: int, y: int, tag: int) -> bytes:
    """Deterministic BGRX (X = 0) pixel pattern."""
    b = (x * 7 + y * 3 + tag * 11) & 0xFF
    g = (x * 5 + y * 11 + tag * 17) & 0xFF
    r = (x * 13 + y * 7 + tag * 29) & 0xFF
    return bytes([b, g, r, 0])


class FbModel:
    """Tracks the expected master framebuffer bytes."""

    def __init__(self) -> None:
        self.width = 0
        self.height = 0
        self.pixels = bytearray()

    def resize(self, width: int, height: int) -> None:
        self.width, self.height = width, height
        self.pixels = bytearray(width * height * 4)

    def raw_rect(self, x: int, y: int, w: int, h: int, tag: int) -> bytes:
        payload = bytearray()
        for dy in range(h):
            for dx in range(w):
                px = pixel(x + dx, y + dy, tag)
                payload += px
                offset = ((y + dy) * self.width + (x + dx)) * 4
                self.pixels[offset:offset + 4] = px
        return rect_header(x, y, w, h, ENC_RAW) + bytes(payload)

    def sha256(self) -> str:
        return hashlib.sha256(self.pixels).hexdigest()


def rich_cursor_rect(hx: int, hy: int, w: int, h: int) -> tuple[bytes, bytes, str]:
    """RichCursor (-239): BGRX pixels + 1-bit mask; returns rect, decoded RGBA, sha256."""
    bgrx = bytearray()
    mask = bytearray((w + 7) // 8 * h)
    for y in range(h):
        for x in range(w):
            bgrx += pixel(x, y, 5 + (x + y) % 3)
        for x in range(w):
            if (x + y) % 3 != 0:
                mask[y * ((w + 7) // 8) + x // 8] |= 0x80 >> (x % 8)
    rect = rect_header(hx, hy, w, h, ENC_RICH_CURSOR) + bytes(bgrx) + bytes(mask)
    rgba = bytearray()
    for y in range(h):
        for x in range(w):
            b, g, r, _ = pixel(x, y, 5 + (x + y) % 3)
            opaque = bool(mask[y * ((w + 7) // 8) + x // 8] & (0x80 >> (x % 8)))
            rgba += bytes([r, g, b, 255 if opaque else 0])
    return rect, bytes(rgba), hashlib.sha256(bytes(rgba)).hexdigest()


def alpha_cursor_rect(hx: int, hy: int, w: int, h: int, inner: int = 0) -> tuple[bytes, bytes, str]:
    """AlphaCursor (-314): s32 inner=0 + BGRA bytes; returns rect, decoded RGBA, sha256."""
    bgra = bytearray()
    rgba = bytearray()
    for y in range(h):
        for x in range(w):
            b = (x * 23 + y * 3 + 40) & 0xFF
            g = (x * 5 + y * 19 + 90) & 0xFF
            r = (x * 11 + y * 7 + 130) & 0xFF
            a = 255 if (x + y) % 4 else 128
            bgra += bytes([b, g, r, a])
            rgba += bytes([r, g, b, a])
    rect = rect_header(hx, hy, w, h, ENC_ALPHA_CURSOR) + s32(inner) + bytes(bgra)
    return rect, bytes(rgba), hashlib.sha256(bytes(rgba)).hexdigest()


def ext_desktop_size_rect(width: int, height: int, screens: list[tuple[int, int, int, int, int, int]], reason: int = 0, status: int = 0) -> bytes:
    payload = bytes([len(screens), 0, 0, 0])
    for sid, sx, sy, sw, sh, flags in screens:
        payload += struct.pack(">IHHHHI", sid, sx, sy, sw, sh, flags)
    return rect_header(reason, status, width, height, ENC_EXT_DESKTOP_SIZE) + payload


def desktop_size_rect(width: int, height: int) -> bytes:
    return rect_header(0, 0, width, height, ENC_DESKTOP_SIZE)


def handshake_none(width: int, height: int, name: bytes = b"Reims Test VNC") -> bytes:
    return (
        BANNER
        + security_list([1])
        + security_result_ok()
        + server_init(width, height, name)
    )


def handshake_vnc(width: int, height: int, name: bytes = b"Reims VNC Auth", types: list[int] | None = None) -> bytes:
    return (
        BANNER
        + security_list(types if types is not None else [2])
        + VNC_CHALLENGE
        + security_result_ok()
        + server_init(width, height, name)
    )


def client_prefix_none() -> bytes:
    return BANNER + bytes([1]) + bytes([1]) + SET_PIXEL_FORMAT + SET_ENCODINGS


def client_prefix_vnc() -> bytes:
    return (
        BANNER
        + bytes([2])
        + VNC_RESPONSE
        + bytes([1])
        + SET_PIXEL_FORMAT
        + SET_ENCODINGS
    )


# --------------------------------------------------------------------------
# Valid sessions
# --------------------------------------------------------------------------


def build_none_session() -> tuple[bytes, dict, dict]:
    W, H = 64, 48
    fb = FbModel()
    fb.resize(W, H)
    stream = bytearray()
    events: list[dict] = []
    outgoing = bytearray()

    stream += handshake_none(W, H, b"Reims Test VNC")
    events.append({"kind": "ready", "width": W, "height": H, "name": "Reims Test VNC"})
    outgoing += client_prefix_none()
    outgoing += fur(False, W, H)

    # Update 1: full Raw rect (tag 1) + overlapping patch (tag 2).
    rect_a = fb.raw_rect(0, 0, 64, 48, 1)
    rect_b = fb.raw_rect(16, 8, 24, 16, 2)
    stream += fb_update([rect_a, rect_b])
    events.append({"kind": "damage", "full": False, "bounds": [0, 0, 64, 48]})
    outgoing += fur(True, 64, 48)

    # Update 2: cursor-only (RichCursor 16x16 at hotspot 3,2) -> no damage event.
    rc_rect, _rc_rgba, rc_sha = rich_cursor_rect(3, 2, 16, 16)
    stream += fb_update([rc_rect])
    events.append({"kind": "cursor", "encoding": "rich", "width": 16, "height": 16, "hotspot": [3, 2], "rgba_sha256": rc_sha})
    outgoing += fur(True, 64, 48)

    # Update 3: DesktopSize -> framebuffer becomes 80x60 zeros, full damage.
    fb.resize(80, 60)
    stream += fb_update([desktop_size_rect(80, 60)])
    events.append({"kind": "damage", "full": True, "bounds": [0, 0, 80, 60]})
    outgoing += fur(True, 80, 60)

    # Update 4: full Raw of the new 80x60 display.
    stream += fb_update([fb.raw_rect(0, 0, 80, 60, 3)])
    events.append({"kind": "damage", "full": False, "bounds": [0, 0, 80, 60]})
    outgoing += fur(True, 80, 60)

    # Non-update messages: Bell and ServerCutText.
    stream += bell()
    events.append({"kind": "bell"})
    stream += server_cut_text(b"hello")
    events.append({"kind": "cut_text", "text": "hello"})

    # Update 5: small patch.
    stream += fb_update([fb.raw_rect(10, 10, 4, 4, 4)])
    events.append({"kind": "damage", "full": False, "bounds": [10, 10, 4, 4]})
    outgoing += fur(True, 80, 60)

    case = {
        "name": "rfb_none_session",
        "file": "rfb_none_session.bin",
        "config": {"password": None, "requests_enabled": True, "shared": True},
        "feed": "whole",
        "byte_by_byte_same_events": True,
        "events": events,
        "outgoing_hex": bytes(outgoing).hex(),
        "final_fb": {"width": 80, "height": 60, "bytes": 80 * 60 * 4, "sha256": fb.sha256()},
        "cursor_final": {"width": 16, "height": 16, "hotspot": [3, 2], "rgba_sha256": rc_sha},
    }
    return bytes(stream), case, {
        "client_prefix_none_hex": client_prefix_none().hex(),
        "none_requests_disabled_prefix_hex": (BANNER + bytes([1, 1]) + SET_PIXEL_FORMAT + SET_ENCODINGS).hex(),
    }


def build_vnc_session() -> tuple[bytes, dict, dict]:
    W, H = 32, 24
    fb = FbModel()
    fb.resize(W, H)
    stream = bytearray()
    events: list[dict] = []
    outgoing = bytearray()

    # Server lists [None, VNC auth]; a client with a password must pick VNC auth (2).
    stream += handshake_vnc(W, H, b"Reims VNC Auth", types=[1, 2])
    events.append({"kind": "ready", "width": W, "height": H, "name": "Reims VNC Auth"})
    outgoing += client_prefix_vnc()
    outgoing += fur(False, W, H)

    # Update 1: Raw full.
    stream += fb_update([fb.raw_rect(0, 0, 32, 24, 6)])
    events.append({"kind": "damage", "full": False, "bounds": [0, 0, 32, 24]})
    outgoing += fur(True, 32, 24)

    # Update 2: AlphaCursor (-314) + Raw patch in one update.
    ac_rect, _ac_rgba, ac_sha = alpha_cursor_rect(1, 1, 8, 8)
    patch = fb.raw_rect(4, 4, 8, 8, 7)
    stream += fb_update([ac_rect, patch])
    events.append({"kind": "cursor", "encoding": "alpha", "width": 8, "height": 8, "hotspot": [1, 1], "rgba_sha256": ac_sha})
    events.append({"kind": "damage", "full": False, "bounds": [4, 4, 8, 8]})
    outgoing += fur(True, 32, 24)

    # Update 3: ExtendedDesktopSize (-308) -> 40x32, one screen.
    fb.resize(40, 32)
    stream += fb_update([ext_desktop_size_rect(40, 32, [(1, 0, 0, 40, 32, 0)])])
    events.append({"kind": "damage", "full": True, "bounds": [0, 0, 40, 32]})
    outgoing += fur(True, 40, 32)

    # Update 4: Raw full of 40x32.
    stream += fb_update([fb.raw_rect(0, 0, 40, 32, 8)])
    events.append({"kind": "damage", "full": False, "bounds": [0, 0, 40, 32]})
    outgoing += fur(True, 40, 32)

    case = {
        "name": "rfb_vnc_auth_session",
        "file": "rfb_vnc_auth_session.bin",
        "config": {"password": VNC_PASSWORD, "requests_enabled": True, "shared": True},
        "feed": "whole",
        "byte_by_byte_same_events": True,
        "events": events,
        "outgoing_hex": bytes(outgoing).hex(),
        "final_fb": {"width": 40, "height": 32, "bytes": 40 * 32 * 4, "sha256": fb.sha256()},
        "cursor_final": {"width": 8, "height": 8, "hotspot": [1, 1], "rgba_sha256": ac_sha},
    }
    return bytes(stream), case, {
        "client_prefix_vnc_hex": client_prefix_vnc().hex(),
    }


def build_vnc_reject() -> tuple[bytes, dict]:
    reason = b"Authentication failed"
    stream = (
        BANNER
        + security_list([2])
        + VNC_CHALLENGE
        + security_result_fail(reason, with_reason=True)
    )
    outgoing = BANNER + bytes([2]) + VNC_RESPONSE
    case = {
        "name": "rfb_vnc_auth_reject",
        "file": "rfb_vnc_auth_reject.bin",
        "config": {"password": VNC_PASSWORD, "requests_enabled": True, "shared": True},
        "error": "AuthFailed",
        "error_detail": "Authentication failed",
        "outgoing_before_error_hex": outgoing.hex(),
    }
    return stream, case


# --------------------------------------------------------------------------
# Invalid and incomplete corpora
# --------------------------------------------------------------------------


def build_invalid() -> tuple[dict[str, bytes], list[dict]]:
    files: dict[str, bytes] = {}
    cases: list[dict] = []

    def add(name: str, data: bytes, password: str | None, error: str, detail=None, events=None) -> None:
        files[f"invalid/{name}.bin"] = data
        case = {
            "name": name,
            "file": f"invalid/{name}.bin",
            "config": {"password": password, "requests_enabled": True, "shared": True},
            "error": error,
        }
        if detail is not None:
            case["error_detail"] = detail
        if events is not None:
            case["events_before_error"] = events
        cases.append(case)

    add("banner_bad_prefix", b"XFB 003.008\n", None, "UnsupportedVersion", "XFB 003.008\\n")
    add("banner_version_3_3", b"RFB 003.003\n", None, "UnsupportedVersion", "RFB 003.003\\n")

    add("security_failure_zero", BANNER + b"\x00" + be32(len(b"no security")) + b"no security", None, "SecurityFailure", "no security")
    add("security_only_tight", BANNER + security_list([16]), None, "UnsupportedSecurityTypes", [16])
    add("security_none_only_with_password", BANNER + security_list([1]), VNC_PASSWORD, "AuthUnavailable")
    add("security_vnc_only_without_password", BANNER + security_list([2]), None, "PasswordRequired")
    add(
        "serverinit_name_too_long",
        BANNER + security_list([1]) + security_result_ok() + be16(64) + be16(48) + PIXEL_FORMAT_BGRX + be32(5000) + b"x" * 16,
        None,
        "ServerNameTooLong",
        5000,
    )
    add(
        "serverinit_zero_size",
        BANNER + security_list([1]) + security_result_ok() + server_init(0, 48, b"zero"),
        None,
        "FramebufferTooLarge",
        {"width": 0, "height": 48},
    )
    add(
        "serverinit_too_tall",
        BANNER + security_list([1]) + security_result_ok() + server_init(64, 3000, b"tall"),
        None,
        "FramebufferTooLarge",
        {"width": 64, "height": 3000},
    )

    base = handshake_none(64, 48)
    ready = [{"kind": "ready", "width": 64, "height": 48, "name": "Reims Test VNC"}]

    add(
        "fbupdate_oob_rect",
        base + fb_update([rect_header(60, 40, 8, 8, ENC_RAW) + b"\x00" * (8 * 8 * 4)]),
        None,
        "InvalidRect",
        {"x": 60, "y": 40, "w": 8, "h": 8},
        ready,
    )
    add(
        "fbupdate_zero_width",
        base + fb_update([rect_header(0, 0, 0, 4, ENC_RAW)]),
        None,
        "InvalidRect",
        {"x": 0, "y": 0, "w": 0, "h": 4},
        ready,
    )
    add(
        "fbupdate_unknown_encoding",
        base + fb_update([rect_header(0, 0, 8, 8, 5)]),
        None,
        "UnsupportedEncoding",
        5,
        ready,
    )
    add(
        "fbupdate_too_many_rects",
        base + b"\x00\x00" + be16(16385),
        None,
        "TooManyRects",
        16385,
        ready,
    )
    add(
        "cursor_too_large",
        base + fb_update([rect_header(0, 0, 600, 8, ENC_RICH_CURSOR)] + [b"\x00" * (600 * 8 * 4 + 75 * 8)]),
        None,
        "CursorTooLarge",
        {"width": 600, "height": 8},
        ready,
    )
    add(
        "richcursor_bad_hotspot",
        base + fb_update([rect_header(9, 0, 8, 8, ENC_RICH_CURSOR) + b"\x00" * (8 * 8 * 4 + 8)]),
        None,
        "InvalidCursor",
        "hotspot",
        ready,
    )
    add(
        "alphacursor_bad_inner",
        base + fb_update([rect_header(0, 0, 8, 8, ENC_ALPHA_CURSOR) + s32(1) + b"\x00" * (8 * 8 * 4)]),
        None,
        "InvalidCursor",
        "alpha inner encoding",
        ready,
    )
    add(
        "extdesktopsize_zero_screens",
        base + fb_update([ext_desktop_size_rect(40, 32, [])]),
        None,
        "BadScreenLayout",
        "zero_screens",
        ready,
    )
    add(
        "extdesktopsize_screen_outside",
        base + fb_update([ext_desktop_size_rect(40, 32, [(1, 0, 0, 48, 32, 0)])]),
        None,
        "BadScreenLayout",
        "screen_bounds",
        ready,
    )
    add(
        "message_unknown_type",
        base + b"\x09",
        None,
        "UnsupportedServerMessage",
        9,
        ready,
    )
    add(
        "colourmap_too_many_entries",
        base + b"\x01\x00" + be16(0) + be16(300) + b"\x00" * 16,
        None,
        "Limit",
        "colourmap entries",
        ready,
    )
    add("random_bytes", bytes(random.Random(0x5EED).randrange(256) for _ in range(64)), None, "UnsupportedVersion")

    return files, cases


def build_incomplete() -> tuple[dict[str, bytes], list[dict]]:
    files: dict[str, bytes] = {}
    cases: list[dict] = []

    def add(name: str, data: bytes, password: str | None, events: list[dict]) -> None:
        files[f"incomplete/{name}.bin"] = data
        cases.append({
            "name": name,
            "file": f"incomplete/{name}.bin",
            "config": {"password": password, "requests_enabled": True, "shared": True},
            "events": events,
            "note": "feeding the whole file must not return an error and must not emit events beyond this list",
        })

    add("banner_partial", b"RFB 003.", None, [])
    add(
        "serverinit_name_partial",
        BANNER + security_list([1]) + security_result_ok() + be16(64) + be16(48) + PIXEL_FORMAT_BGRX + be32(10) + b"Reim",
        None,
        [],
    )
    partial_raw = handshake_none(64, 48)
    partial_raw += (
        b"\x00\x00"
        + be16(1)
        + rect_header(0, 0, 64, 48, ENC_RAW)
        + b"".join(pixel(x, y, 9) for y in range(10) for x in range(64))
    )
    add(
        "raw_rect_partial",
        partial_raw,
        None,
        [{"kind": "ready", "width": 64, "height": 48, "name": "Reims Test VNC"}],
    )
    # ServerCutText longer than the 64 KiB buffer cap: parser must skip it
    # without buffering; this truncated prefix produces no event and no error.
    cut_text_skip = handshake_none(64, 48) + b"\x03\x00\x00\x00" + be32(100_000) + b"A" * 10
    add("cuttext_skip_partial", cut_text_skip, None, [{"kind": "ready", "width": 64, "height": 48, "name": "Reims Test VNC"}])

    return files, cases


# --------------------------------------------------------------------------
# wingeom.ndjson validation (hand-written; schema-exact samples)
# --------------------------------------------------------------------------

WINGEOM_REQUIRED = ["v", "type", "inst", "seq", "t"]


def validate_wingeom() -> int:
    path = HERE / "wingeom.ndjson"
    raw = path.read_bytes()
    assert len(raw) <= 100 * 1024, f"wingeom.ndjson too large: {len(raw)} bytes"
    lines = [line for line in raw.decode("utf-8").splitlines() if line.strip()]
    last_seq = None
    inst = None
    order: list[int] = []
    for number, line in enumerate(lines, 1):
        assert len(line.encode("utf-8")) <= 120 * 1024, f"line {number} too long"
        value = json.loads(line)
        assert isinstance(value, dict), f"line {number} not an object"
        for key in WINGEOM_REQUIRED:
            assert key in value, f"line {number} missing {key}"
        assert value["v"] == 2, f"line {number} v != 2"
        if value["type"] == "hello":
            assert value["seq"] == 0, "hello must have seq 0"
            inst = value["inst"]
        else:
            assert value["inst"] == inst, f"line {number} inst changed"
            if last_seq is not None:
                assert value["seq"] == last_seq + 1, f"line {number} seq gap"
            last_seq = value["seq"]
        if value["type"] == "snap":
            windows = value["windows"]
            assert len(windows) <= 256
            order = [w["id"] for w in windows]
            for index, w in enumerate(windows):
                assert w["z"] == index, f"line {number} window z mismatch"
                assert set(w) >= {"id", "pid", "layer", "z", "bundle", "app", "x", "y", "w", "h", "on_screen", "minimized"}
                assert w["layer"] >= 0
                assert w["app"], "app must not be empty"
        if value["type"] == "delta":
            put = value.get("put", [])
            put_ids = [w["id"] for w in put]
            del_ids = value.get("del", [])
            assert len(set(put_ids)) == len(put_ids), f"line {number} duplicate put id"
            assert len(set(del_ids)) == len(del_ids), f"line {number} duplicate del id"
            new_ids = [i for i in put_ids if i not in order]
            alive = [i for i in order if i not in del_ids] + new_ids
            if "order" in value:
                assert len(value["order"]) == len(set(value["order"])), f"line {number} duplicate order id"
                assert sorted(value["order"]) == sorted(alive), f"line {number} order is not a permutation of live ids"
                order = list(value["order"])
            else:
                assert not new_ids, f"line {number} new id without order"
                assert not del_ids, f"line {number} del without order"
            for w in put:
                assert w["z"] == order.index(w["id"]), f"line {number} put z is not the current order index"
    assert last_seq is not None and inst is not None
    return len(lines)


# --------------------------------------------------------------------------
# Main
# --------------------------------------------------------------------------


def main() -> int:
    _self_check_des()

    (HERE / "invalid").mkdir(parents=True, exist_ok=True)
    (HERE / "incomplete").mkdir(parents=True, exist_ok=True)

    valid_cases: list[dict] = []

    none_bytes, none_case, none_extra = build_none_session()
    (HERE / "rfb_none_session.bin").write_bytes(none_bytes)
    valid_cases.append(none_case)

    vnc_bytes, vnc_case, vnc_extra = build_vnc_session()
    (HERE / "rfb_vnc_auth_session.bin").write_bytes(vnc_bytes)
    valid_cases.append(vnc_case)

    reject_bytes, reject_case = build_vnc_reject()
    (HERE / "rfb_vnc_auth_reject.bin").write_bytes(reject_bytes)

    invalid_files, invalid_cases = build_invalid()
    for rel, data in invalid_files.items():
        (HERE / rel).write_bytes(data)

    incomplete_files, incomplete_cases = build_incomplete()
    for rel, data in incomplete_files.items():
        (HERE / rel).write_bytes(data)

    cases = {
        "generated_by": "gen_fixtures.py",
        "provenance": "synthetic RFC 6143 RFB 3.8 + QEMU wire shapes; live 5 s capture deferred to a dedicated engine/VNC probe",
        "limits": {
            "max_width": 5120, "max_height": 2160, "max_server_name": 4096,
            "max_rects_per_update": 16384, "max_cursor_dim": 512, "max_cut_text_bytes": 65536,
        },
        "pixel_format_hex": PIXEL_FORMAT_BGRX.hex(),
        "set_pixel_format_hex": SET_PIXEL_FORMAT.hex(),
        "encodings": ENCODINGS,
        "set_encodings_hex": SET_ENCODINGS.hex(),
        "vnc_auth": {
            "password": VNC_PASSWORD,
            "challenge_hex": VNC_CHALLENGE.hex(),
            "key_munged_hex": vnc_munge_key(VNC_PASSWORD.encode()).hex(),
            "response_hex": VNC_RESPONSE.hex(),
        },
        "client_prefixes": {**none_extra, **vnc_extra},
        "valid": valid_cases,
        "vnc_auth_reject": reject_case,
        "invalid": invalid_cases,
        "incomplete": incomplete_cases,
    }
    (HERE / "rfb_cases.json").write_text(
        json.dumps(cases, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n"
    )

    wingeom_lines = validate_wingeom()

    total = 0
    for path in sorted(HERE.rglob("*")):
        if path.is_file() and path.name != "gen_fixtures.py" and "__pycache__" not in path.parts:
            total += path.stat().st_size
    print(f"DES KAT ok; VNC response {VNC_RESPONSE.hex()}")
    print(f"wrote {len(valid_cases)} valid, {len(invalid_cases)} invalid, {len(incomplete_cases)} incomplete RFB fixtures")
    print(f"wingeom.ndjson: {wingeom_lines} lines ok")
    print(f"total fixture files size (excluding generator): {total} bytes")
    if total > 1024 * 1024:
        print("ERROR: fixtures exceed 1 MiB budget", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
