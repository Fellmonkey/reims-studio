# Gate 0 guest probes

This directory holds the macOS guest instrumentation used for Gate 0
measurements:

- `yav_probe.swift` — one-shot universal CLI probe for window/display listing,
  raw ScreenCaptureKit frame collection, Accessibility tree/menu/press/resize,
  and background input.
- `trim/` — host-runnable Python helper that generates or merges a launchd
  `disabled.plist` from conservative profiles, plus the guest audit recipe.

Nothing here is embedded in the launcher; the probe is a diagnostic tool built
by `.github/workflows/build-yav-probe.yml`.

## Requirements and permissions

- macOS 14.0 or newer, with the Xcode command line tools (`swiftc`, `lipo`,
  `codesign`).
- `windows`, `capture-window` and `alias-test` need **Screen Recording**
  permission for the calling terminal/app. Without it the commands print a JSON
  error with `"error": "screen_recording_not_granted"` and exit 3 without
  prompting.
- `ax-dump`, `ax-menu`, `ax-press` and `ax-resize` need **Accessibility**
  permission. Without it they print `"error": "accessibility_not_trusted"`
  and exit 3. `AXIsProcessTrusted()` is reported on every result.
- `bg-input` reports `ax_trusted` and `post_event_preflight` but still attempts
  the call. Whether the target reacts is not asserted.

The probe is ad-hoc signed by CI, so its designated requirement changes on
every rebuild and macOS may need the permission re-granted after replacing the
binary.

## Build

```sh
swiftc -O -swift-version 5 -target arm64e-apple-macosx14.0 yav/guest/yav_probe.swift -o yav_probe.arm64e
swiftc -O -swift-version 5 -target x86_64-apple-macosx14.0 yav/guest/yav_probe.swift -o yav_probe.x86_64
lipo -create yav_probe.arm64e yav_probe.x86_64 -output yav_probe
codesign --force --sign - yav_probe
codesign --verify --strict yav_probe
file yav_probe
./yav_probe --help
./yav_probe --version
```

If the toolchain rejects `arm64e-apple-macosx14.0`, substitute
`arm64-apple-macosx14.0` for that slice; the workflow does this fallback
automatically and logs it. The CI artifact is `yav-probe-universal`.

All subcommands print one bounded JSON object per invocation to stdout (compact,
sorted keys). `--json` is accepted where shown for symmetry. Exit codes:

| Code | Meaning |
| --- | --- |
| 0 | success (also `bg-input` when `available` is false) |
| 1 | runtime failure (window not found, AX error, write failure) |
| 2 | usage error |
| 3 | missing Screen Recording or Accessibility permission |

## Probe modes

### `windows`

```sh
./yav_probe windows --json
```

Queries `SCShareableContent.current` and reports displays (`display_id`,
`frame`, `sc_width`, `sc_height`, `scale`, `is_main`) and windows (`window_id`,
`pid`, `bundle_id`, `app_name`, `title`, `frame`, `is_on_screen`, `layer`, plus
`display_id` and `scale` derived from the owning display and
`NSScreen.backingScaleFactor`). It also reads `CGWindowListCopyWindowInfo`
(`bounds`, `layer`, `owner`, `alpha`, `is_on_screen`) and emits a
`comparison` array per reported window with `delta_sc_minus_cg`,
`margins_cg_minus_sc`, `cg_bounds_contain_sc_frame` and
`shadow_margin_detected`. Shadow margins are measured from the two APIs'
reported geometry, not assumed; a positive margin is evidence that the
CGWindowList bounds extend beyond the ScreenCaptureKit frame. Lists are capped
(`--max-windows N`, default 500; CG list capped at 1000) with `truncated`
reported.

### `capture-window`

```sh
./yav_probe capture-window 12345 --seconds 3
./yav_probe capture-window --title "Example Window" --seconds 5 --fps 30 --out first.ppm
./yav_probe capture-window --title "TextEdit" --width 1280 --height 800 --out first.bgra
```

Captures one window through
`SCContentFilter(desktopIndependentWindow:)` with an `SCStream` and these
settings:

- `pixelFormat = kCVPixelFormatType_32BGRA` (raw surfaces only; no H.264/HEVC
  encoding is requested)
- `showsCursor = false`, `ignoreShadowsSingleWindow = true`,
  `queueDepth = 3`, `capturesAudio = false`
- `minimumFrameInterval` from `--fps` (default 60, i.e. `1/60` s)
- `width`/`height` from the window frame in points multiplied by the display
  backing scale, unless `--width` and `--height` are both supplied

`--title SUBSTRING` matches window titles case-insensitively and prefers an
on-screen window when several match (`matched_window_count` reports how many).
`--out FILE` writes the first frame as raw tightly packed BGRA by default, or
PPM P6 when the path ends in `.ppm` or `--out-format ppm` is given
(`--out-format raw` forces raw BGRA).

The JSON summary reports the selected window, config, and `stats`: sample and
frame counts, empty samples, first/last PTS and wall times, PTS and wall
interval summaries (min/mean/p50/p95/p99/max), idle gaps (`gaps` records and
`gap_count` using `max(2 × frame interval, 100 ms)`), observed pixel
format/dimensions/bytesPerRow, distinct sampled frame checksums, and
mean/variance of sampled luma for the first and last frames. Frames are
statistics only; if no frame arrives the command still exits 0 with
`frames: 0`. Occluded/covered windows are measured as delivered by
ScreenCaptureKit; no visibility or occlusion behavior is claimed.

`stats.alias` reports the same IOSurface/Metal alias instrumentation as
`alias-test` (bounded to the first 240 frames, with detail `sample_records` for
the first 8; `config` includes `iosurface_metal_alias: true` and
`alias_pool_depth: 3`). The alias path does not lock or copy pixel bytes; the
existing checksum/luma sampling in `stats.observed` is a separate read-only
measurement path. Alias failures are informational only and do not change
`capture-window`'s exit code.

### `alias-test`

```sh
./yav_probe alias-test 12345 --seconds 3
./yav_probe alias-test --title "Example Window" --frames 120 --fps 60
./yav_probe alias-test --title "TextEdit" --width 1280 --height 800 --seconds 2 --frames 30
```

`alias-test` uses the same `SCContentFilter(desktopIndependentWindow:)` window
selection and `SCStreamConfiguration` as `capture-window` (raw
`kCVPixelFormatType_32BGRA`, `showsCursor = false`,
`ignoreShadowsSingleWindow = true`, `queueDepth = 3`, `capturesAudio = false`,
`minimumFrameInterval` from `--fps`; no H.264/HEVC or other VideoToolbox
encoding is requested). `--seconds` is a hard cap (default 3); `--frames N`
stops early once at least N frames have arrived (whichever comes first).

Each captured `CVPixelBuffer` (up to 240 frames per run) is checked for an
IOSurface backing (`CVPixelBufferGetIOSurface`) and aliased to an `MTLTexture`
through a shared `CVMetalTextureCache` created from
`MTLCreateSystemDefaultDevice()` using
`CVMetalTextureCacheCreateTextureFromImage` with `kCVPixelFormatType_32BGRA`
mapped to `MTLPixelFormat.bgra8Unorm` and `MTLTextureUsage.shaderRead`. The
alias path reads only buffer and surface metadata; it never locks the base
address or copies pixel bytes (`cpu_copy_performed: false`). The alias ring
keeps at most 3 `CVMetalTexture` handles (one per `queueDepth` slot), evicting
the oldest, and `CVMetalTextureCacheFlush` runs when capture stops.

The JSON summary has `config` (including `iosurface_metal_alias: true` and
`alias_pool_depth: 3`), `window`, `matched_window_count`, `frames`, `samples`,
`empty_samples`, `observed` (pixel format/dimensions/bytesPerRow when a frame
arrived), and `alias`:

- `metal_available`, `device_name`, `cache_created`, `cache_create_status`;
- `samples`, `surfaces_present`, `surfaces_absent`, `alias_ok`, `alias_failed`;
- `unique_surfaces`, `unique_surface_ids` (bounded list, at most 16),
  `unique_surface_ids_truncated`, `pool_depth_target` (3), `ring_capacity` (3),
  `ring_evictions`, `ring_surface_ids` (surface IDs still in the ring at flush,
  at most 3), `max_concurrent_alias_textures`, `distinct_aliases`;
- `same_iosurface_ok`, `same_iosurface_mismatch`, `same_iosurface_unavailable`,
  `texture_property_mismatches`;
- `cpu_copy_performed` (always false), `cache_flushed`, `alias_samples_capped`,
  `alias_sample_limit` (240), `last_alias_cv_return`, `failure_reasons`,
  `primary_error`, `ok`, and bounded `sample_records` for the first 8 samples
  (surface presence, `surface_id`, `surface_seed`, surface dimensions,
  bytesPerRow, pixel format and plane count, `alias_attempted`, `alias_ok`,
  `alias_error`, texture width/height/pixel format/storage mode/usage,
  texture IOSurface id/matches, and `ring_live_textures`).

Exit code is 0 whenever capture ran, even when alias verification failed; in
that case `ok` is false, `error` names the primary issue (`metal_unavailable`,
`texture_cache_unavailable`, `no_frames`, `iosurface_absent`, or the alias
failure reason / `alias_failed`), and `failure_reasons` has the counts.
Runtime capture failures (missing Screen Recording permission, window not
found, stream start/stop error) exit nonzero (3 for permission, 1 for runtime).
The final Vulkan `VkImage` import is outside this guest CLI; `alias-test`
reports only the IOSurface-to-MTLTexture alias layer so it can be correlated
with host-side import evidence.

### `ax-dump`, `ax-menu`, `ax-press`, `ax-resize`

```sh
./yav_probe ax-dump --pid 1234 --max-depth 6 --max-nodes 400
./yav_probe ax-menu --bundle com.example.app --json
./yav_probe ax-press --pid 1234 --role AXButton --title "OK"
./yav_probe ax-press --bundle com.example.app --window-title "Settings" --identifier "save-button"
./yav_probe ax-resize --pid 1234 --width 900 --height 600 --x 100 --y 100
./yav_probe ax-resize --bundle com.example.app --window-title "Main" --width 900 --height 600
```

- `ax-dump` performs a bounded depth-first walk from the application AX
  element (default: frontmost app; `--pid P` or `--bundle ID` selects a target)
  and returns a flat `nodes` list with `index`, `parent`, `depth`, `role`,
  `subrole`, `title`, `description`, `identifier`, bounded `value`, `position`,
  `size`, `enabled` and `actions`. `max-depth` defaults to 6, `max-nodes` to
  400; `truncated` and `node_count` are reported.
- `ax-menu` reads `kAXMenuBarAttribute` and returns top-level menus and their
  items (role, title, enabled, identifier, shortcut character/virtual key/glyph,
  raw modifier mask and decoded modifier names, plus nested submenus up to
  `--max-depth`, default 4) under `menu_bar.menus`. A node budget (`--max-nodes`,
  default 2000) bounds traversal; `menu_bar.top_level_titles` lists top-level
  menu names directly.
- `ax-press` searches the app tree (optionally scoped to the AX window whose
  title contains `--window-title`) for elements matching all supplied selectors
  (`--role`, `--title` exact, `--title-contains`, `--identifier`,
  `--description`), selects `--index N` (default 0), and performs
  `kAXPressAction`. It reports the element description, action list,
  `supports_press`, `performed` and the `AXError` code/name; exit is 1 when
  the action fails.
- `ax-resize` selects an AX window by `--window-title` substring or
  `--window-index` (default 0, first AX window) and sets `kAXSizeAttribute`
  and optionally `kAXPositionAttribute` (`--x`/`--y` together), retrying size
  after the move. It reports `settable`, per-attribute AX errors, and
  `before`/`after` AX position and size, exiting 1 if either set fails.
  Applications may enforce minimum sizes or adjust position after resizing;
  the `after` values are what AX reports back.

### `bg-input`

```sh
./yav_probe bg-input --pid 1234 --kind click --x 640 --y 400
./yav_probe bg-input --pid 1234 --kind key --keycode 8 --flags cmd
./yav_probe bg-input --pid 1234 --kind key --keycode 36
```

Resolves `SLEventPostToPid` at runtime with `dlopen`/`dlsym` (trying the
SkyLight framework, already-loaded images, and `RTLD_DEFAULT`) using
`@convention(c) (pid_t, CGEvent) -> Void`; no private headers are used. It
creates `CGEvent` mouse down/up events (`--kind click`, `--x`/`--y` in global
display coordinates, optional `--button left|right`) or key down/up events
(`--kind key`, `--keycode K`, optional `--flags cmd,shift,alt,ctrl`) and posts
both directly to the pid rather than the HID event tap.

The result always includes `available`, `resolved`, `called`,
`effect_asserted: false`, `ax_trusted` and `post_event_preflight`. If the
symbol cannot be resolved the command emits `"available": false`, posts
nothing, and exits 0. `SLEventPostToPid` returns void, so there is no status
code (`call_result: null`); whether the target app acts on the event must be
verified separately. The probe does not move the host cursor through
`CGEvent.post(tap:)`.

## Service trim helper

`trim/service_trim.py` (Python standard library only, runs on the host)
generates or merges a `disabled.plist` for the guest. See `trim/README.md` for
profile semantics and the Gate 0 measurement procedure.

```sh
python yav/guest/trim/service_trim.py --profile minimal --dry-run
python yav/guest/trim/service_trim.py --profile minimal --out disabled.plist
python yav/guest/trim/service_trim.py --profile swift --existing existing.plist --out merged.plist --force
python yav/guest/trim/service_trim.py --list-profiles
python yav/guest/trim/service_trim.py --audit
python -m unittest discover -s yav/guest/trim -v
```

Profiles are `minimal`, `webkit`, `swift` and `full`; core services such as
WindowServer, loginwindow, Finder and Dock are protected and never emitted.
`--existing` preserves unrelated entries, `--out` refuses to overwrite without
`--force`, and an unknown profile exits nonzero.

## Gate 0 scenario checklist

1. **Window capture settings** — run `capture-window` on a normal and a fully
   covered/occluded window; record `config` (32BGRA,
   `ignoreShadowsSingleWindow: true`, `showsCursor: false`, `queueDepth: 3`,
   `capturesAudio: false`, minimum frame interval), `stats.observed` pixel
   format/dimensions/bytesPerRow and frame counts. No claim of success for
   occluded windows beyond delivered frames.
2. **Geometry and shadow margins** — run `windows`; compare
   `comparison[].delta_sc_minus_cg` and `margins_cg_minus_sc` across apps and
   window styles to quantify any frame/shadow margin differences.
3. **Idle frames** — leave the target window idle for the chosen duration and
   verify whether frame count is 0 (or record whatever arrives along with
   `gaps`/interval stats).
4. **Accessibility** — `ax-dump` node counts/depth, `ax-menu` File/Edit/View
   top-level titles and items, `ax-press` on a harmless control, `ax-resize`
   before/after on a resizable window.
5. **Background input** — `bg-input` click and key to a target pid;
   record `available`/`resolved` and verify the effect separately.
6. **Service trim audit** — follow `trim/README.md`: baseline idle RAM/VRAM,
   `__DATA_CONST` dirty pages and disabled-service state, apply a generated
   profile in the guest, reboot, re-measure and compare.
7. **IOSurface→Metal alias path** — run `alias-test` on the target window
   (`--frames 120` or `--seconds 2`) and record `config` (32BGRA,
   `queueDepth: 3`, no video encoding), `observed`, and `alias`:
   `metal_available`, `cache_created`, `samples == alias_ok`,
   `alias_failed == 0`, `surfaces_present`, `unique_surfaces`,
   `max_concurrent_alias_textures <= 3`, `same_iosurface_mismatch == 0`,
   `cpu_copy_performed: false`, and `cache_flushed: true`. `capture-window`
   also embeds the same instrumentation as `stats.alias`.
