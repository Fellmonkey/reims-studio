# `reims-stream` contract fixtures

These files are the frozen binary/text fixtures for the `reims-stream` wire
contract. They are pure test data: no production code lives here and no
secrets are included (the VNC password `reims123` and the DES challenge are
fixture literals).

## Provenance and licensing

- **RFB fixtures** are synthetic. They follow RFC 6143 (RFB 3.8: protocol
  version, security types `None` (1) and `VNC Authentication` (2), SecurityResult,
  ClientInit/ServerInit, pixel format, SetEncodings, FramebufferUpdate) and
  QEMU's documented wire behaviour for the extensions we request
  (`ui/vnc.h`: `-240` XCursor, `-239` RichCursor, `-223` DesktopSize, `-308`
  ExtendedDesktopSize, `-314` AlphaCursor; `ui/vnc.c` `vnc_cursor_define` for
  the cursor payloads; `ui/cursor.c` for the 512×512 cursor cap).
- **A real 5 s RFB capture from the pinned engine is deliberately deferred**
  until an engine probe proves `-vnc ...,display=gfx` and `password=on` on the
  Reims builds. When it lands it belongs in `capture/` with its QEMU
  `--version`, engine id, resolution and a note that it contains no user data;
  do not replace these deterministic fixtures with it — add it as an extra
  case.
- **`wingeom.ndjson`** is hand-written to the v2 schema; it is not captured
  from a running guest and will be joined by a captured sample in a separate
  fixture once the helper ships.
- This directory is part of the repository and is licensed under Apache-2.0
  (see `LICENSE` / `NOTICE`). The implementation and fixtures are original
  Reims Studio work.
- The VNC Authentication challenge-response is single DES-ECB with a
  bit-reversed password key, exactly as RFC 6143 §7.2.2 / QEMU's
  `vnc_munge_des_rfb_key` do. `gen_fixtures.py` contains a small pure-Python
  DES used only to compute and self-check the known answer (FIPS 46-3 KAT
  `133457799BBCDFF1` + `0123456789ABCDEF` → `85E813540F0AB405`); the result was
  cross-checked with an independent DES implementation.

## Files

| Path | Purpose |
|---|---|
| `gen_fixtures.py` | Deterministic generator (Python 3, stdlib only). Rewrites all `*.bin`, `rfb_cases.json`, and validates `wingeom.ndjson`. Run `python gen_fixtures.py` from this directory. |
| `rfb_cases.json` | Machine-readable expectations for every RFB fixture: config, event sequence, expected client outgoing bytes (hex), final framebuffer dimensions/sha256, cursor hashes, error variants and incomplete-input cases. |
| `rfb_none_session.bin` | Security type None. 64×48 ServerInit, Raw rectangles (overlapping), RichCursor (-239) cursor-only update, DesktopSize (-223) to 80×60, Raw full frame, Bell, ServerCutText, final Raw patch. |
| `rfb_vnc_auth_session.bin` | Security list `[1, 2]` with a password configured → client must pick VNC auth (2). 32×24 ServerInit, Raw, AlphaCursor (-314) + Raw patch in one update, ExtendedDesktopSize (-308) to 40×32 (one screen), Raw full frame. |
| `rfb_vnc_auth_reject.bin` | VNC auth handshake followed by `SecurityResult = 1` and reason `Authentication failed` (expect `AuthFailed(Some("Authentication failed"))`). |
| `invalid/*.bin` | One malformed message per file; `rfb_cases.json.invalid` names the expected `RfbError` variant and, where useful, the first error detail. |
| `incomplete/*.bin` | Valid prefixes that end mid-message. Feeding the whole file must return `Ok`, never error, and emit only the listed events. |
| `wingeom.ndjson` | 16 NDJSON lines (seq 0..15) covering `hello`, `snap`, `delta`, `hb`, `activate`, `launch`, `terminate`, `space`; schema-exact samples for stream consumers. |

Committed total is well under the 1 MiB budget (~90 KiB at the time of
writing).

## RFB fixture details

- **Client pixel format** (`SetPixelFormat`, 20 bytes):
  `00 00 00 00 | 20 18 00 01 | 00 FF 00 FF 00 FF | 10 08 00 | 00 00 00`
  (32 bpp, depth 24, little-endian, true colour, max 255/255/255, shifts
  R=16 G=8 B=0). Stored pixels are **B, G, R, X** in memory order.
- **Encodings** (`SetEncodings`, 24 bytes): `02 00 00 05` followed by s32 BE
  `[0, -223, -308, -314, -239]` (Raw, DesktopSize, ExtendedDesktopSize,
  AlphaCursor, RichCursor).
- **ServerInit** declares the server's own format: 32 bpp, depth 24,
  little-endian, true colour, R-shift 16 / G-shift 8 / B-shift 0. The client
  still sends `SetPixelFormat` immediately after `ServerInit`.
- **RichCursor (-239)** payload (QEMU): `w*h*4` pixel bytes in the client
  pixel format (BGRX) followed by `ceil(w/8)*h` mask bytes, MSB-first, bit 1 =
  opaque. Fixture decode: `A=255` where the mask bit is 1, else 0.
- **AlphaCursor (-314)** payload (QEMU): `s32 inner = 0` followed by
  `w*h*4` bytes `B, G, R, A` (little-endian `0xAARRGGBB`). Fixture decode:
  RGBA with straight alpha. `-240` XCursor is never requested.
- **DesktopSize (-223)**: no payload; framebuffer is recreated zeroed at the
  rect's `w×h`, `Damage { full: true, bounds: [0,0,w,h] }`.
- **ExtendedDesktopSize (-308)**: rect `x` = reason code, rect `y` = status
  code (both 0 in the fixture), payload = `u8 nscreens`, 3 pad bytes, then per
  screen `u32 id, u16 x, u16 y, u16 w, u16 h, u32 flags`. Status 0 applies the
  new `w×h`; non-zero status leaves the size unchanged.
- **Events order**: `Ready` after `ServerInit`; a cursor pseudo-rect emits
  `Cursor` while the rect is parsed; `Damage` is emitted once at the end of a
  `FramebufferUpdate` if at least one Raw rect or a resize was applied. A
  cursor-only update emits no `Damage` but still completes the update (the
  client sends its next `FramebufferUpdateRequest`).
- **Client outgoing bytes** in `rfb_cases.json.valid[].outgoing_hex` are the
  full expected `poll_outgoing()` concatenation after feeding the whole file
  with `requests_enabled: true`: version reply, security choice, (VNC
  response), ClientInit shared=1, SetPixelFormat, SetEncodings, and one
  `FramebufferUpdateRequest` per `FramebufferUpdate`. Request format is 10
  bytes: `03 <inc> 00 00 00 00 <w:u16be> <h:u16be>`.
- `rfb_cases.json.client_prefixes.none_requests_disabled_prefix_hex` is the
  bytes expected with `requests_enabled: false` (no update requests at all).
- `final_fb.sha256` is the SHA-256 of the master framebuffer bytes
  (`width*height*4`, BGRX) after feeding the whole file. `cursor_final` and
  cursor events carry the SHA-256 of the decoded RGBA cursor bytes
  (`w*h*4`, R,G,B,A).
- Limits assumed by the expectations (also in `rfb_cases.json.limits`):
  max 5120×2160, max server name 4096, max 16384 rects per update, max cursor
  512×512, max buffered ServerCutText 65536 bytes (longer text is skipped by
  streaming and emits no event).

### How the stream crate consumes `rfb_cases.json`

1. Build `RfbClient::new(config, SharedFrame::new(0,0))` from each case's
   `config` (`password`, `requests_enabled`, `shared: true`).
2. Feed the file bytes (whole for `valid`, `invalid`, `incomplete`). For
   `valid` cases with `byte_by_byte_same_events: true`, feed a second client
   one byte at a time and assert the same event sequence and final framebuffer.
3. Compare the event list against `events` in order: `kind` and fields
   (`width/height/name`, `full`, `bounds` = bounding box of the damage region,
   cursor `encoding/width/height/hotspot/rgba_sha256`, `text`); `bell` has no
   fields. Do not assert exact damage rect decomposition, only the bounding
   box and `full`.
4. Compare `poll_outgoing()` to `outgoing_hex` (or `client_prefix_*_hex` for
   the disabled-requests variant); for `rfb_vnc_auth_reject` compare the bytes
   drained before the error to `outgoing_before_error_hex`.
5. Assert final `FrameBuffer` dimensions and `sha256`, and the final
   `cursor()` hash. Use the `vnc_auth` block as a known-answer test for the
   DES helper (`key_munged_hex`, `response_hex`).
6. `invalid` cases: `push_bytes` must return `Err` whose variant name matches
   `error` (see the `RfbError` enum in `reims_stream::rfb`); when
   `events_before_error` is present, the events returned before the error must
   match it (the error is returned from the same `push_bytes` call that
   consumes the bad bytes; an implementation may return the preceding events
   separately only if the public API documents it — the contract is
   `push_bytes -> Result<Vec<RfbEvent>, RfbError>`, so drain valid whole
   messages first, then error on the malformed one).
   `error_detail` documents the expected payload for variants that carry data
   (e.g. `{"x":60,"y":40,"w":8,"h":8}` for `InvalidRect`).
7. `incomplete` cases: `push_bytes` must return `Ok` with exactly the listed
   events (empty for a partial handshake) and no error. `cuttext_skip_partial`
   exercises the bounded skip path for ServerCutText lengths above 64 KiB.
8. `rfb_none_session.bin` + `rfb_vnc_auth_session.bin` are also the
   `push_bytes` fuzz seeds (proptest: random chunking, prefix feeding, bit
   flips must never panic and must keep memory bounded).

## `wingeom.ndjson`

16 lines, one JSON object per line, `v: 2`, contiguous `seq` 0..15, a single
`inst` (`3fa9c2d1`). `gen_fixtures.py` checks the invariants (seq contiguity,
`z == index` on `snap`, delta `put`/`del`/`order` consistency, each delta
`put` entry carrying its current order index in `z`, required fields,
at most 256 windows).

Sequence summary:

| seq | type | What it exercises |
|---|---|---|
| 0 | `hello` | handshake fields (`arch`, `sr`, `disp`, `scale`) |
| 1 | `snap` | 7 windows front-to-back: Safari (1042), Notes (1043), iTerm2 (1044), Notes floating panel layer 3 (1045), Dock layer 20 (1050), Control Center layer 24 (1051), minimized Calculator offscreen (1052, `on_screen=false`, `minimized=true`); `title` omitted everywhere (`sr=false`) |
| 2 | `delta` | window resize/move (1042) + z-order change via `order` + `front_pid` change; existing ids only |
| 3 | `hb` | heartbeat |
| 4 | `activate` | NSWorkspace activation event (Safari pid 412) |
| 5 | `delta` | order change only (`put: []`, `order: [...]`) |
| 6 | `launch` | app launch event (Demo pid 730) |
| 7 | `delta` | new window 1060 inserted at the front + Notes title appears after `sr` flips to `true`; `order` includes the new id |
| 8 | `delta` | iTerm2 1044 minimized (`on_screen=false`, `minimized=true`), no `order` (existing id only); `front_pid` stays 730 while Demo (1060) is still frontmost |
| 9 | `terminate` | Demo terminates |
| 10 | `delta` | window removal (`del: [1060]`) + `order` shrinking the list |
| 11 | `hb` | heartbeat |
| 12 | `space` | Space switch event (`space_id`) |
| 13 | `delta` | iTerm2 restored (`on_screen=true`, `minimized=false`), no `order` |
| 14 | `hb` | heartbeat before keyframe |
| 15 | `snap` | periodic keyframe: titles present for 1042/1043/1045 (one with an em dash to exercise UTF-8), others omitted |

Expected `WindowTree::build` for `AppWindows` (useful for integration
assertions):

- A valid snapshot `menubar` slot creates one synthetic `MenuBar` node at the
  front (`z = 0`, `surface = MENUBAR_SURFACE_ID`, `window_id = 0`, layer 25)
  with bounds `(x0, 0, x1 - x0, h)` and the resolved front-application
  identity in `AppWindows`; `MacMode` adds no synthetic menu bar node because
  its full-display desktop includes the real strip.
- `Dock` (1050) and `Control Center` (1051) are classified/filtered out.
- 1045 (layer 3, pid 512) attaches as `Sheet { owner: app_surface_id(1043),
  owner_pid: 512 }`.
- 1052 (Calculator) stays in the tree as an `App` node with `minimized=true`,
  `on_screen=false`, `visible=false`.
- `title` falls back to `app` whenever omitted.
- `MacMode` yields a single full-display `MAC_DESKTOP_SURFACE_ID` placement.

The bridge `/windows` v2 merge contract can be
replayed line by line over this file: seq 0-15 are gap-free, seq 2's `order`
is a permutation of the live ids, seq 7's `order` adds 1060, seq 10 removes
it, and seq 8/13 are existing-id-only updates without `order`.
