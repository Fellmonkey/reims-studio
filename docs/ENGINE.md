# Engine build

The engine is built by CI, never by the launcher and never on a user machine.
`.github/workflows/build-engines.yml` clones the pinned upstream revisions,
compiles QEMU and the engine tools twice (Windows and Linux), packs a bundle per
platform and publishes the archives plus `index.json` to a per-channel GitHub
Release.

This page is the operator reference: what to configure, how to trigger a build,
how to reproduce one locally and what the published state means.

## Repository variables

The workflow reads these variables (`gh variable set NAME --body VALUE`). Each
has a pinned-commit default, so a run without variables is still reproducible;
set the variable to move a pin without editing the workflow.

| Variable | Meaning | Default |
|---|---|---|
| `VGPU_REF` | `reims-vgpu` commit (40-hex SHA) or branch | pinned SHA in `build-engines.yml` |
| `QEMU_REF` | QEMU commit used for the Linux bundle | pinned SHA |
| `QEMU_REF_WINDOWS` | QEMU commit used for the Windows bundle | pinned SHA |
| `VGPU_REF_DEVELOPMENT` | `reims-vgpu` commit the master and development channels build instead of `VGPU_REF` | pinned SHA in `build-engines.yml` (Fellmonkey `feat/window-stream` head) |
| `QEMU_REF_DEVELOPMENT` | QEMU commit the master and development channels build instead of `QEMU_REF`/`QEMU_REF_WINDOWS` (used for both the Windows and Linux legs) | pinned SHA in `build-engines.yml` (upstream `v11.2.0` `a5c3a4f942`, same as `QEMU_REF`) |

Current upstream defaults (2027-01-01): `VGPU_REF` is
`steelbrain/reims-vgpu` master `95761eed42437066d215ce39e9322d7bca1bbf9d`,
which pins `metal2vulkan` `8ae20d2afb38519216390d3154bf9636be8f1fe8` and its
`vendor/qemu` submodule at `a5c3a4f942d9f9c649c1658268393b822487323e`;
`QEMU_REF` and `QEMU_REF_WINDOWS` both default to that v11.2.0 commit,
because `steelbrain/reims-vgpu-v11.2.0` now carries the Windows WHPX fixes
as well as the Linux changes (the older `steelbrain/reims-vgpu-rebase-2`
head is `3e434b7019b061ab4b2eed68b9add8427e598f3b`). `QEMU_REF_DEVELOPMENT`
defaults to the same upstream v11.2.0 commit on both workflows. That upstream
master head contains the merged 2027-01-01 PRs (#452, #457, #444, #447, #443,
#446, #448, #451, #454, #453, #456, #468 Windows volume keys).

The master and development channels build the Fellmonkey `reims-vgpu` fork
instead of the steelbrain `VGPU_REF` above: `feat/window-stream` (based on
upstream `edc165b3cf`, not current master, plus three fork-only commits: the
Windows pool suspend gate `7db90e7d8`, the `REIMS_VGPU_HEADLESS_MODE`
per-start headless size override `562e53aef`, and a pin to the Fellmonkey
`metal2vulkan` fork `1a6b95ccb` synced with upstream `bd15c439e` for the NVIDIA
capture-replay driver-bug row). Both workflows default `QEMU_REPO_DEVELOPMENT`
to upstream `steelbrain/qemu-reims-vgpu` and `QEMU_REF_DEVELOPMENT` to upstream
`v11.2.0` `a5c3a4f942d9f9c649c1658268393b822487323e`, so master/development no
longer depend on a Fellmonkey QEMU fork branch: the fork-only QEMU commit
`abda115eac` (VNC refresh latency and 1 ms USB keyboard polling) ships in
`patches/qemu/` and is applied to the QEMU checkout by the patch queue on every
channel. The master/development `win64` and `linux64` bundles therefore ship
suspend and the Stream display profile (`window-stream`); `patched` keeps the
upstream pins above and applies `patches/` and `patches/qemu/`. Upstream
`95761eed4` already carries the headless display-mode configuration (PR #452),
but not the fork's env override, Windows pool gate or `metal2vulkan` row; the
two Rust fork commits are in `patches/` and the QEMU commit is in
`patches/qemu/` (see [The patch queue](#the-patch-queue)), while the
`metal2vulkan` fork change cannot travel through the queue and keeps
master/development on the `reims-vgpu` fork. When the remaining fork changes
land upstream, drop the fork-pointing steps and restore the upstream pins as
the defaults. `QEMU_REF_DEVELOPMENT` stays overridable with a repository
variable, but a variable that still names the old Fellmonkey
`feat/window-stream` head `4062e64c` must be cleared or pointed at the upstream
pin: the patch is reverse-skipped on that old fork head instead of being
applied there. Both workflows keep the same pin block; update
`build-engines.yml` and `build-engines-arm.yml` together when a pin moves.

Manifest `capabilities` by channel and target (the launcher reads the
installed bundle's `manifest.json`; the published index does not carry
this list):

| Channel | `win64` | `linux64` | `win32-native-aio` |
|---|---|---|---|
| `master` | `host-drop`, `vm-suspend`, `window-stream` | `host-drop`, `vm-suspend`, `window-stream` | — (not emitted) |
| `development` | `host-drop`, `vm-suspend`, `window-stream` | `host-drop`, `vm-suspend`, `window-stream` | — (not emitted) |
| `patched` | `host-drop` | `host-drop` | — (not emitted) |

- `host-drop` is the launcher-facing capability name for live host drag-in: the
  engine's window owns a real drop target (OLE on Windows, XDND on Linux X11,
  a `wl_data_device` on Linux Wayland) that reports enter (with the dragged
  host paths), over, leave and drop as JSON events to
  `REIMS_VGPU_WINDOW_HOST_DRAG_URL` with `REIMS_VGPU_WINDOW_HOST_DRAG_TOKEN` as
  the bearer token (the persistent per-VM `vms/<name>/host-drag.token`). The
  bridge's `POST /host-drag` route takes those events and the drop answer names
  the effect (`copy`/`none`). The launcher sets the env when the VM's
  `drop_to_guest` toggle is on; the bridge relays the drag to the guest agent,
  which opens a native macOS `NSDraggingSession` via `overlayd` and reports when
  its panel is ready and the drag has started, so the launcher presses the
  panel's reported centre and only then drives the pointer with QMP. A drag the
  guest does not accept is answered `none` and its staged files are cleaned up.
  Older engines used the same capability name for the removed paste/click drop
  reports; the launcher no longer has that path.
- Drag-out is the same window in the other direction: the launcher sets
  `REIMS_VGPU_WINDOW_DRAG_OUT_DIR` to `<portable>/drag-out/<vm>` at every start
  (the engine reads it on Windows and Linux, and requires every staged path to
  lie inside that directory). A guest drag uploads a `reims-drag-manifest.txt` into its
  portal staging dir first; the simple format is `id=<batch>` then flat
  `name=<upload name>` / `size=<bytes>` pairs, while a drag carrying folders
  (or renamed paths) also writes `extended=1`, `item=<top-level item>`,
  `dir=<relative folder path>` and a `path=<relative file path>` after each
  file's size. The logical values are percent-encoded per `/` component so
  any original macOS name (spaces, punctuation, hidden files, Unicode)
  survives; upload names are portal filenames, synthetic when needed so a
  `.DS_Store` or reserved host name never stalls the upload. The guest agent
  expands folders recursively (empty folders included, links skipped),
  uploads their files flat to the portal and keeps the logical tree in that
  manifest. The launcher's watcher decodes the tree, maps each component to
  a name the host filesystem can store (only characters Windows refuses and
  edge spaces are replaced; Unicode and internal spaces stay; collisions get
  ` copy` names) and recreates the folders and placeholder files inside the
  exchange,
  publishes a generation-stamped `request` (`gen=<n>`, then one absolute
  staged path per top-level item) and copies each portal file over its
  placeholder as it lands, then writes `ready` (`gen=<n>`) once all files
  are whole. It accepts at most 64 top-level items, 1024 files and 2048
  folders, 16 GiB together.
  A direct hand-off without a manifest writes `request` and `ready` together
  after its downloads finish. The engine leaves a request alone until `ready`
  matches and takes it only while the left button is held with the guest's
  drag at an edge: it writes `taken`, runs the host's own drag (OLE on
  Windows, XDND on Linux X11, a `wl_data_source` on Linux Wayland; folders
  go out whole with their trees, every regular file marked as from the
  internet on Windows) so the pointer leaves the window and the drop lands where the mouse
  is, then writes `result` (`dropped`/`cancelled`) and lifts the guest's
  buttons. A request that waits as the button goes down or up is answered
  `cancelled`, and a drag that never reaches the edge or is superseded leaves
  the files where they were: nothing is copied to a host folder behind the
  person's back. The old `REIMS_DRAG_OUT_DIR` name is no longer read.
- `vm-suspend` is advertised only where the device-snapshot support
  actually ships - the master/development fork builds above (QEMU
  VMState/WHPX suspend plus gated capture-replay). The `patched` channel
  keeps the upstream pins and applies `patches/` and `patches/qemu/` (the
  Windows QEMU patches add `DiscardVirtualMemory` guest-page reclaim and the
  stopped-VM `reclaim-zero` monitor command; they do not add VMState snapshot
  support), does not run the fork capability step, so it advertises only
  `host-drop` and suspend stays unavailable there.
- Advertising `vm-suspend` declares that support; it does not decide
  exactness on a given GPU/host. At VM start the engine runs its own
  empirical capture-replay probe (five guarded copies) and keeps
  capture-replay only where it copies exactly. The launcher's Doctor
  `vm-suspend` finding reports only the probe's preconditions (capability
  advertised, GPU probed, no `METAL2VULKAN_CAPTURE_REPLAY` override); the
  probe at start is what decides.
- `window-stream` declares the Stream display profile: a headless
  `reims-vgpu` display with a per-start size override
  (`REIMS_VGPU_HEADLESS_MODE=<width>x<height>`) driving QEMU VNC on the
  `display=gfx` head, with low-latency VNC refresh (dirty frames wake the
  refresh at once and the idle interval is capped at 100 ms), 1 ms USB
  keyboard polling, and the QEMU keymaps packaged under
  `share/qemu/keymaps/` so `-vnc` starts without an extra `-L`. The
  low-latency VNC refresh and 1 ms USB keyboard polling come from
  `patches/qemu/0001-qemu-vnc-refresh-latency-usb-polling.patch`, applied to
  the QEMU checkout on every channel; the launcher-facing capability is still
  advertised only by the `master` and `development` x64 bundles (`win64`,
  `linux64`): `patched` builds upstream with the queues but does not run the
  fork capability step, and ARM beta bundles keep `vm-suspend` only until the
  Stream path is verified on ARM hardware.
- `win32-native-aio` is **not emitted by any leg of `build-engines.yml`
  today** (the table above is the operator fact, not a plan). The
  launcher gates on it: on Windows, a VM whose `disk_cache` is anything
  but Default refuses registration with "this engine has no
  win32-native-aio capability for a non-default disk cache" — so with
  current bundles every non-Default Windows `cache=` mode is unusable,
  and only Default registers. To enable it, union the capability in the
  **Windows** manifest step exactly like `host-drop` (in the step's
  shell, never its `env:` — see Plumbing below):
  `export ENGINE_CAPABILITIES="${ENGINE_CAPABILITIES:+$ENGINE_CAPABILITIES }win32-native-aio"`
  before `generate-manifest.sh` runs. Linux legs never set it; the
  capability is Windows-only vocabulary.

Plumbing: for master/development, `point-snapshot-forks` writes
`ENGINE_CAPABILITIES=vm-suspend window-stream` to `$GITHUB_ENV` on the x64
workflow and `ENGINE_CAPABILITIES=vm-suspend` on the ARM workflow (its calls
omit the `window-stream` input); each manifest step in `build-engines.yml`
then unions `host-drop` onto it
(`${ENGINE_CAPABILITIES:+$ENGINE_CAPABILITIES }host-drop`), and
`generate-manifest.sh` splits the result into repeated `--capability`
flags for `make_manifest.py`, which deduplicates and sorts. On `patched`
the variable is unset, so the union is `host-drop` alone. A manifest step
must never set `ENGINE_CAPABILITIES` in its own `env:` — a step env entry
shadows `$GITHUB_ENV` and silently dropped the channel capabilities from
every master/development manifest, leaving `host-drop` as the only
capability.

Always prefer a 40-character SHA. A branch name is accepted, but the workflow
then stores the resolved SHA in `build-state.json` for the next changelog range.

The engine toolchain is the nightly in the workflow `env` block (`NIGHTLY`);
the Windows leg appends `-x86_64-pc-windows-gnullvm`. `rust-toolchain.toml`
pins the launcher toolchain and is unrelated to the engine build.

## Channels and tags

| Channel | Default host | Release tag | Purpose |
|---|---|---|---|
| `master` | Windows and Linux | `engines-master` | Pinned upstream revision |
| `development` | opt-in | `engines-development` | Latest WHPX and iGPU fixes |
| `patched` | opt-in | `engines-patched` | Pinned upstream plus `patches/*.patch` and `patches/qemu/*.patch` |

Only `engines-master` is published at the moment. The launcher falls back to
its `index.json` when another channel returns 404, so selecting an unpublished
channel cannot produce a catalog error.

ARM bundles use a parallel set of tags, `engines-arm-<channel>`; they are
never published under `engines-<channel>` (see
[ARM channel (beta)](#arm-channel-beta)).

- A manual run takes the channel from the `channel` input.
- A tag push takes it from the tag name: pushing `engines/development` builds
  the `development` channel and publishes it. Any other `engines/**` tag name is
  rejected by the `Resolve the engine channel` step.
- The channel is passed to every job as one output, so the archive name, the
  `manifest.json` `engine_id`, the release tag and the index base URL cannot
  disagree.
- `v*` tags belong to the launcher release (`.github/workflows/release-app.yml`).

### Engine update offers

The launcher offers a newer engine build on the dashboard only for
channels the user subscribes to (`engine_update_channels` in
`ui_settings.toml`; the default subscription is Master only, edited in
Settings → Engine updates). The candidate is the newest subscribed build
strictly newer than the VM's recorded engine, compared by `built_at` /
engine-id timestamp — a build from an unsubscribed channel is never
offered, and the master catalog fallback never masquerades as another
channel's update. Because `patched` is unpublished (its queue now has
patches, but no `engines-patched` release is published, see Known gaps),
subscribing to it currently never produces an offer; it will start working
unchanged once that channel publishes.

### Engine/launcher version compatibility

Two independent version gates keep a bundle and the launcher that runs it
compatible, in opposite directions:

- `min_launcher_version` (optional, in both `manifest.json` and the index
  entry, sourced from `engine-meta.toml`) gates **engine → launcher**: a
  launcher older than the stated dotted version will not offer, install,
  apply or (headlessly) accept the bundle; the newest *compatible* build is
  offered instead, and a skipped newest build is logged once.
  **Absent means compatible with every launcher**, which is how all
  already-published engines keep working.
- `abi_version` gates **launcher → engine**: the launcher only uses bundles
  whose ABI is inside its supported range (`1..=LATEST_ABI` in
  `reims_platform::adapter`); out-of-range builds are skipped the same way.

Publish-timing warning: `engine-meta.toml` currently sets
`min_launcher_version = "0.6.0"`. Engines carrying the field must only be
published once the 0.6.0 launcher is released. Older launchers parse both
files with `deny_unknown_fields`, so they reject the *whole* index or
manifest over the unknown field — fail-safe, but it takes that launcher's
entire catalog down with the new build rather than merely skipping it.
Merged previous index entries are passed through verbatim by
`make_index.py`, so older builds in the catalog keep their original shape.

Enforcement lives at offer evaluation, install (pre-download, then again
against the unpacked manifest, cleaning up on mismatch), apply-to-VM, and
the headless `--check`. Starting a VM through the GUI does not re-check the
recorded bundle's minimum — install/apply are the enforcement points.

## Targets

| Leg | Runner | Bundle prefix | Notes |
|---|---|---|---|
| Windows | `windows-latest` | `win64` | MSYS2 CLANG64 toolchain, MSVC `reims-ctl`, `.exe` binaries |
| Linux | `ubuntu-22.04` | `linux64` | system `gcc`/`clang`, GNU binutils `nm`, glibc 2.35 baseline |

Both legs produce `<prefix>-<channel>-<build-id>.tar.zst` with a `manifest.json`
inside. The build id is the UTC stamp of the run (`20261202T180000Z`), so
archive names are readable and sort chronologically. The launcher only ever
sees these bundles.

### ARM channel (beta)

`.github/workflows/build-engines-arm.yml` is the ARM engine channel: the same
factory as `build-engines.yml`, but every output lives in the separate
`engines-arm-<channel>` release. It is beta: the pipeline is wired end to
end, but the bundles are untested on real hardware (caveats below).

Triggers, jobs and artifacts:

- `workflow_dispatch` takes `channel` (`master`, `development` or `patched`,
  required), `publish` (upload to GitHub Releases), `skip_unchanged` (compare
  only) and an optional base64 `changelog` summary; a tag push
  `engines-arm/**` builds and publishes the channel named in the tag
  (`engines-arm/development`). There is no schedule. `gh workflow run
  build-engines-arm.yml -f channel=master -f publish=true` is the manual
  equivalent.
- `decide` (`ubuntu-22.04`) resolves the channel, reads the previous
  `build-state.json` from `engines-arm-<channel>` and runs
  `scripts/ci/check_rebuild.py`. `linux-arm64` (`ubuntu-22.04-arm`, only when
  a rebuild is needed) builds QEMU with `--target-list=aarch64-softmmu` plus
  `qemu-img`, collects the bundle, builds the Vulkan selection layer, writes
  the manifest and packs the archive. `publish-index` (`ubuntu-22.04`, the
  only `contents: write` job) runs only for `publish` or a tag push after a
  successful build; its first step refuses any release tag except
  `engines-arm-<channel>`.
- The runner is `ubuntu-22.04-arm`, the prefix `linux_aarch64`, the emulator
  `qemu-system-aarch64` (an ARM host runs arm64 macOS guests under KVM), the
  guest payload the arm64e one from `guest/prebuilt-arm64e/set.toml`, and
  the tool `reims-ctl` (arm64 IPSW restore lives in its linked
  `reims-restore` library; upstream ships no standalone `reims-restore`
  binary) - no `reims-util`, no OVMF (arm64 VMs boot through the
  `reims-ctl`/Ambrosia restore path). The manifest is
  generated with `ENGINE_PREFIX=linux_aarch64`, `OS_NAME=linux` and
  `ARCH=aarch64` (so it carries `"arch": "aarch64"`) with `host-drop`, the
  `arm-beta` marker that flags the bundle as untested, and `vm-suspend` on
  `master`/`development`; ARM bundles do not advertise `window-stream`.
- The archive is `linux_aarch64-<channel>-<build-id>.tar.zst`; the workflow
  artifacts are `arm-engine-linux_aarch64-<channel>` and
  `arm-engine-build-state`.
- `engines-arm-<channel>` (release title `ARM engines <channel>`) is a
  separate release with its own `index.json`, `build-state.json` and
  per-build `CHANGELOG-<build-id>.md`, written by `make_index.py --arch
  aarch64` (every entry carries `"arch": "aarch64"`, and a shared/x64
  previous index is rejected instead of merged). It is cumulative like the
  x64 release: archives and changelogs stay, only the index, the build state
  and the release notes are replaced. The workflow never reads or writes
  `engines-<channel>`.

The launcher's catalog is per architecture: on `aarch64` it fetches
`https://github.com/Fellmonkey/reims-studio/releases/download/engines-arm-<channel>/index.json`
and caches it as `index-<channel>-aarch64.json`; on `x86_64` it keeps
`engines-<channel>` and `index-<channel>.json`. Catalog selection and the
install checks filter by (OS, architecture), so an ARM host never sees an x64
engine and vice versa. On aarch64 a 404 - from the channel index or from the
ARM master fallback - is the expected "no ARM engine published for this
channel yet" state: empty catalog, nothing cached, no error. A master
fallback on aarch64 points at the ARM master index, never the x86_64 one.

Why the separation: ARM entries carry `"arch": "aarch64"` (`HostArch`;
absent means `x86_64`, so every already-published bundle keeps its meaning).
Launchers that predate the field parse the index and the manifest with
`deny_unknown_fields`, so one ARM entry in the shared index would take down
every x64 engine for them. `scripts/make_index.py` therefore hard-fails on
ARM engine prefixes (`linux_aarch64-*`, `win_aarch64-*`, `win_arm64-*`, ...)
in the shared mode instead of skipping them with a warning; `--arch aarch64`
builds the ARM index and accepts only `linux_aarch64` and `win_aarch64`
archives.

The ARM64 launcher builds are beta assets too: `release-app.yml` gains two
`continue-on-error` legs (`windows-arm64-beta` on `windows-11-arm`,
`aarch64-pc-windows-msvc`, and `linux-arm64-beta` on `ubuntu-22.04-arm`,
`aarch64-unknown-linux-gnu`) that publish
`reims-studio-windows-arm64-beta.exe`,
`reims-studio-linux-arm64-beta.tar.gz` and
`reims-studio-linux-arm64-beta.AppImage` when they succeed, never blocking the
x64 assets; the x64 asset names are unchanged and remain what old launchers
autoupdate from. The autoupdater maps (OS, architecture, package format) to
those names, so a release without a beta asset offers ARM users no update - the
safe outcome.

Windows ARM64 has the launcher but no engine: upstream `reims-vgpu` has no
Windows ARM64 support (table below), so its catalog stays empty.

Keep these invariants when touching the workflow:

- Never publish an ARM archive or an `arch` field to `engines-<channel>`:
  `scripts/ci/publish-index.sh` derives the release tag from the build
  architecture and refuses anything except `engines-arm-<channel>` for an
  ARM build.
- Never push an `engines/**` tag for it: the ARM channel uses
  `engines-arm/**`.
- Never reuse the `win64` or `linux64` prefixes: `linux_aarch64` keeps the
  ARM bundle distinguishable from every shipping engine.

What a green run proves: the engine sources compile on an ARM host, QEMU
builds with `aarch64-softmmu`, the bundle collects and packs with the arm64
layout, the manifest is generated, and a publishing run updates the ARM
release. The launcher's own ARM coverage rides the existing CI jobs as beta
matrix legs in `ci.yml` (`gates` and `windows` on `ubuntu-22.04-arm` and
`windows-11-arm`, the same gate list as x64, `continue-on-error: true`,
skipped on the release path): they compile and test the workspace on ARM
hosts.

What neither proves: KVM/WHPX/HVF acceleration, the GPU/Metal-Vulkan path or
booting macOS. An ARM build can only be smoke-tested, not verified, in an ARM
VM: an arm64 VM on an x86 host runs under QEMU TCG and cannot provide nested
KVM/WHPX or the GPU path, and GitHub's ARM runners are VMs without nested
virtualization too. Real verification needs ARM hardware (KVM on ARM Linux,
HVF on Apple Silicon).

Upstream support status (from upstream recon - this describes the upstream
engine, not a Reims Studio support claim):

| Host | Upstream `reims-vgpu` | Notes |
|---|---|---|
| Linux arm64 | supported | Ships a `linux-arm64` archive; QEMU `aarch64-softmmu`; arm64 macOS guests under KVM |
| macOS arm64 | supported | HVF |
| Windows arm64 | explicitly unsupported | `install.ps1` requires AMD64, MSYS2 CLANG64 only, the xtask Windows dist is `x86_64-pc-windows-gnullvm`, no VM profile for Windows/aarch64 |

Linux ARM is the usable beta platform end to end: on Linux you can install
the ARM engine from `engines-arm-<channel>` and create (and start) an arm64
macOS VM through the bundled `reims-ctl` (KVM on ARM Linux; the arm64 create
path is Linux-only). On ARM hosts the x86_64 VM start path is refused with an
explanation and the platform adapter renders only the x86_64 command.

The beta caveats are real: the embedded macOS guest helpers (`guest-agent`,
`wingeom`, `overlayd`) are x86_64 Mach-O builds, so they do not run inside an
arm64 guest, and the Windows TAP driver is x64-only. The ARM launcher builds
and the ARM engine bundles are untested on real hardware and carry no support
claim.

## Triggers

| Trigger | Behaviour |
|---|---|
| `workflow_dispatch` | Builds; publishes only when `publish` is checked |
| Tag push `engines/**` | Builds and publishes |
| Weekly `schedule` | Compares watched inputs only; compiles when something changed and never publishes |

`decide` prints why a rebuild is or is not needed. Set `skip_unchanged` on a
manual run to get the same compare-only behaviour. The
[ARM channel](#arm-channel-beta) is a separate workflow with its own release:
manual dispatch or `engines-arm/**` tags, and it never touches
`engines-<channel>`.

## What a build does

1. `decide` clones `VGPU_REF`, downloads `build-state.json` from the channel
   release and runs `scripts/ci/check_rebuild.py`. Its output (`rebuild`,
   `previous_revision`) gates the two compile jobs.
2. `clone-upstream.sh` checks out the pinned `reims-vgpu`, `QEMU_REF` (Linux) or
   `QEMU_REF_WINDOWS` (Windows) into `upstream/`, then `apply-patch-queue`
   applies `patches/*.patch` to `upstream/reims-vgpu` and `patches/qemu/*.patch`
   to its `vendor/qemu` checkout (see [The patch queue](#the-patch-queue)).
3. The runner installs the engine packages, the pinned nightly and Python 3.12
   (needed by QEMU's meson).
4. `make qemu` builds the system emulator; `ninja` adds `qemu-img`.
5. `collect-bundle.sh` assembles `upstream/reims-vgpu/bundle/` (`bin/`,
   `firmware/`, `vaapi/`, `share/qemu/`, `licenses/`), asserts that the built
   QEMU advertises the engine devices, and reports the optional
   video-disable property and the VA-API driver. `share/qemu/` carries the
   QEMU keymaps under `keymaps/` (`keymaps/en-us` and the rest of the source
   set), because VNC loads `keymaps/en-us` from the data directory at
   startup and fails without it. Newer upstream engines have
   no video-disable property; the manifest then stores `video_prop_name:
   null`. Prebuilt OVMF is optional: newer upstream builds generate it on
   first VM creation via `reims-util` (edk2-ovmf), and the manifest then
   records the standard 4 MiB size. Licence texts for bundled components —
   and, on Windows, for each shipped MSYS2 runtime DLL — are collected under
   `licenses/`; a text a pin does not carry warns instead of failing the
   build.
6. `build-layer.sh` compiles `VkLayer_reims_gpu_select`, `generate-manifest.sh`
   writes `bundle/manifest.json`, `pack.sh` writes the archive.
7. `publish-index` downloads both archives, builds `index.json` with
   `scripts/make_index.py` and the per-build changelog with
   `scripts/make_changelog.py`, then uploads the archives, `index.json`,
   `build-state.json` and that build's `CHANGELOG-<build-id>.md` to
   `engines-<channel>`. There is deliberately no shared `CHANGELOG.md`
   asset: every build would rewrite it and lose earlier summaries. The
   launcher reads the changelog embedded in each `index.json` entry; the
   per-build asset is the readable copy of the same text. An optional
   prepared AI summary (dispatch input `changelog`, base64) is composed
   above the collected commits as a `### Summary` section.
8. A release is cumulative. Each build adds its archives and one
   `CHANGELOG-<build-id>.md` asset; older builds stay downloadable and the
   index keeps them. Only `index.json`, `build-state.json` and the
   aggregated `RELEASE_NOTES.md` are replaced.
   `cargo run -p xtask -- release-notes` builds a one-line-per-build
   timeline (build time, build id, commit count, range) for the GitHub
   release notes.

Only `publish-index` has `contents: write`. Both compile jobs run upstream code
with a read-only token.

## The patch queue

Every channel applies every `patches/*.patch` to the throwaway upstream
`reims-vgpu` checkout and every `patches/qemu/*.patch` to its `vendor/qemu`
checkout, with `git apply --check` first. Application is idempotent: a patch
whose changes are already present in the pinned checkout is skipped (the
reverse check succeeds), so a checkout that already carries a change via a fork
or a future upstream merge is a no-op instead of a conflict. The guard fails a
`patched` run when `patches/` or `patches/qemu/` is missing or empty, so an
unpatched engine can no longer be published as `patched`; other channels skip
cleanly when the QEMU queue is empty. Both platforms run the same step, which
resolves the patch paths from the repository root and fails clearly if the
QEMU checkout directory is missing, and `scripts/ci/check_rebuild.py`
fingerprints `patches` recursively (including `patches/qemu/`) with the other
local build inputs.

The `reims-vgpu` queue holds the two fork-only commits, verified to apply to
the pinned upstream `95761eed4`, plus a follow-up height-range patch:

- `patches/0001-reims-vgpu-headless-mode-env.patch` (`562e53aef`):
  `REIMS_VGPU_HEADLESS_MODE` overrides the headless display size per start.
- `patches/0002-reims-vgpu-windows-pool-suspend.patch` (`7db90e7d8`):
  removes the non-Linux gate on `replay_identity` so a Windows host may
  suspend.
- `patches/0003-reims-vgpu-headless-mode-height.patch` follows `0001` and
  widens the headless override height to `360..=7680` (width stays
  `640..=7680`), matching the launcher's 640x360 minimum. Fork channels keep
  reverse-skipping `0001` and `0002` and apply `0003` over the fork head;
  `patched` applies `0003` after `0001`.

The QEMU queue carries the fork-only QEMU commit and the Windows page-reclaim
patches independently of the Fork QEMU branch:

- `patches/qemu/0001-qemu-vnc-refresh-latency-usb-polling.patch`
  (`abda115eac`, "Add VNC refresh latency and 1 ms USB keyboard polling"): on
  top of upstream `c6443b7fef` (fork head `4062e64c`), it adds the display
  refresh kick and changed-frame refresh in `reims-graphics-pci`, VNC refresh
  base/step/max intervals of 16/10/100 ms in `ui/vnc.c`, and 1 ms USB keyboard
  polling in `hw/usb/dev-hid.c`. It applies cleanly to upstream QEMU
  `a5c3a4f942` and reverse-applies cleanly on the fork head `4062e64c`.
  Master/development now build upstream `a5c3a4f942` and forward-apply this
  patch; a checkout that already carries the fork commit (for example an
  operator pin still at `4062e64c`) reverse-checks and skips it.
- `patches/qemu/0002-qemu-windows-balloon-discard.patch`: routes Windows
  guest RAM discard through `DiscardVirtualMemory` with a
  `VirtualAlloc(MEM_RESET)` + `VirtualUnlock` fallback, so a stopped VM can
  return discarded guest pages to the host without the Unix `madvise` path.
- `patches/qemu/0003-qemu-zero-page-reclaim.patch`: adds the HMP
  `reclaim-zero [min_kb]` command for a stopped VM. It scans guest RAM blocks
  page by page and discards contiguous all-zero runs of at least `min_kb`
  KiB (256 KiB default) while the guest is stopped via QMP `stop`; short runs
  are left alone because per-run discard calls dominate scan time. It then
  trims the QEMU process working set (`SetProcessWorkingSetSize(-1, -1)` on
  Windows), so pages still referenced by a device's view of the shared RAM
  section leave the resident set too. Discarded pages read back as zero. The
  command is a host-side reclaim primitive; it does not replace a guest
  balloon driver. Live measurement on the WHPX host dropped QEMU's paused
  working set from ~9.42 GB to 9.38 MB (-99.90% while stopped, with the
  working-set trim) and resume remained sub-second.

The two `reims-vgpu` Rust fork commits are already in the Fellmonkey
`feat/window-stream` fork checkout (master/development) and skipped there by
the reverse check. The rest of the fork delta that stays outside the queues is
the `metal2vulkan` pin:

- The Fellmonkey `metal2vulkan` pin (`1a6b95ccb`, based on upstream
  `bd15c439e`) is a Cargo dependency of another repository, and upstream
  `reims-vgpu` `95761eed4` pins `steelbrain/metal2vulkan` `8ae20d2afb`. Upstream
  still applies the NVIDIA capture-replay driver-bug row to every driver
  version; the fork's `e61cdf639` starts the row at `620.70.06`, so moving
  master/development to upstream without updating that dependency would lose
  capture replay on older NVIDIA drivers.

The Windows WHPX fixes (throwaway-partition TSC probe, `WHvResetPartition`
guard, full-state save/restore) are in upstream `steelbrain/reims-vgpu-v11.2.0`
`a5c3a4f942`, which pins `QEMU_REF`, `QEMU_REF_WINDOWS` and (now by default)
`QEMU_REF_DEVELOPMENT`. The VNC refresh latency and 1 ms USB keyboard polling
changes for master/development and `patched` live in
`patches/qemu/0001-qemu-vnc-refresh-latency-usb-polling.patch`; neither workflow
depends on the Fellmonkey `qemu-reims-vgpu` `feat/window-stream` branch any
more.

Before moving `VGPU_REF` to a newer upstream commit, check whether it merges an
engine-owned clipboard (a QEMU clipboard property or a `reims-vgpu` window
clipboard): the launcher's guest-agent/guest-bridge clipboard is the sole
active owner today, and enabling a second owner would double-sync. Confirm that
Window/Stream start arguments still add no `-object win32-clipboard`,
`qemu-vdagent`, `virtserialport`, `spicevmc` or clipboard `-device`/`-chardev`
options, that RFB `SetEncodings` still excludes `0xC0A1E5CE` and `-318`, that no
`ClientCutText` is sent, and that incoming `ServerCutText` remains notice-only
(run the clipboard guard rows in `tests/regressions.tsv`).

## Upstream mutations in CI

QEMU's upstream build does not match our bundle layout in a few places, so the
workflow edits the ephemeral checkout and the disposable runner. These are not
committed anywhere and must stay no-ops for other channels:

| Where | Mutation | Why |
|---|---|---|
| Windows build | `sed` on `upstream/reims-vgpu/Makefile` (`qemu-system-x86_64` → `.exe`) | The Makefile asks ninja for the extensionless name; meson emits `.exe` |
| Linux build | `nm` calls in `xtask/src` rewritten to `/usr/bin/nm` | `xtask` calls `nm` by bare name |
| Linux runner | `/usr/lib/bfd-plugins` moved aside | GNU `nm` loads LLVMgold and aborts on rustc bitcode |
| Windows bundle | `mt.exe` embeds `scripts/app.manifest` into every `bundle/bin/*.exe` | UTF-8 and `longPathAware` for all executables, not just the emulator |

They are tracked as CI-23 in the audit: the long-term fix is to move them into
the `patches/` queue or upstream, which requires a patch set neither platform
has today. If you add one, extend the `LOCAL_WATCH` list in
`scripts/ci/check_rebuild.py` so the fingerprint changes.

## build-state.json

`build-state.json` is published next to `index.json` in each channel release and
records the inputs of the last build:

- `revision` — resolved `reims-vgpu` HEAD commit;
- `channel` — the channel that produced the state;
- `build_id` — UTC stamp of the build, also used in the archive name and the
  per-build changelog asset;
- `sources` — SHA-256 fingerprints of the watched upstream trees
  (`Makefile`, `xtask/src`, `guest/prebuilt`, `firmware/prebuilt`, …) and of the
  local build scripts;
- `ref/vgpu` (the resolved commit, even when a branch was requested),
  `ref/qemu`, `ref/qemu_windows` — the engine revisions, plus `repo/vgpu` —
  the `reims-vgpu` repository they were resolved from.

The next run rebuilds when any fingerprint differs, when a requested revision
changes, or when `--force` is passed. Reading it is the fastest way to answer
"why did CI rebuild?".

## Reproducing a build locally

The scripts run from any directory and take their defaults from `lib.sh`, but
`collect-bundle.sh` still requires a `GITHUB_OUTPUT` target. Start from a
clean clone:

```bash
export VGPU_REPO=https://github.com/steelbrain/reims-vgpu.git
export QEMU_REPO=https://github.com/steelbrain/qemu-reims-vgpu.git
export VGPU_REF=<sha> QEMU_REF=<sha>
export CHANNEL=master ENGINE_PREFIX=linux64 OS_NAME=linux
export ENGINE_BUILD_ID="$(date -u +%Y%m%dT%H%M%SZ)"
export GITHUB_OUTPUT="$(mktemp)"
export VIDEO_PROP=video-disable        # optional, from collect-bundle's output
export BINARY_SUFFIX=""                # ".exe" on Windows, empty on Linux
export QEMU_REF_WINDOWS=<sha>
export ENGINE_CAPABILITIES="host-drop" # add vm-suspend window-stream for a fork checkout (master/development x64 in CI)

bash scripts/ci/clone-upstream.sh
# install the distro packages listed in .github/workflows/build-engines.yml
bash scripts/ci/collect-bundle.sh
bash scripts/ci/build-layer.sh
bash scripts/ci/generate-manifest.sh
bash scripts/ci/pack.sh
```

Apply the patch queues after `clone-upstream.sh`: each `patches/*.patch` to
`upstream/reims-vgpu` and each `patches/qemu/*.patch` to
`upstream/reims-vgpu/vendor/qemu`, forward-applying when `git apply --check`
passes and skipping when `git apply --reverse --check` passes (the same
contract as `.github/actions/apply-patch-queue`).

Helper functions (`repo_root`, `require_env`, `python_bin`, `engine_id`,
`retry`, `die`) live in `scripts/ci/lib.sh`; `python_bin` refuses interpreters
without `tomllib` (Python < 3.11). A `.env.example` covering this list is
planned (D-12); until then the block above is the source.

## Known gaps

- `engine-meta.toml` (single source for `abi_version`,
  `supported_macos_range` and `min_launcher_version`) is read by
  `make_manifest.py` and `make_index.py`, and `publish-index` compares the
  produced `index.json` against it. The
  workflow still passes those values explicitly through
  `generate-manifest.sh`; if the file changes, that script must follow, and the
  comparison step fails loudly until it does.
- Version constants and the nightly bump (`NIGHTLY`) are edited by hand. They
  are outside dependabot's reach.
- The `patched` channel has non-empty `patches/` and `patches/qemu/` queues and
  passes the empty-queue guards, but it still builds the upstream pins,
  advertises only `host-drop`, and has not been published. Master/development
  now take QEMU from upstream `a5c3a4f942` plus `patches/qemu/` and still use
  the older-based Fellmonkey `reims-vgpu` fork for the `metal2vulkan`
  capture-replay row; moving them fully onto upstream `95761eed4` still needs
  that `metal2vulkan` row handled outside `patches/`. No engine build has been
  run with the new QEMU defaults yet, and a repository variable
  `QEMU_REF_DEVELOPMENT` that still pins the old fork head `4062e64c` must be
  cleared or updated first.
- `scripts/ci/check_rebuild.py` should watch `engine-meta.toml`; it does not
  yet, so a change to that file alone does not trigger a rebuild.
