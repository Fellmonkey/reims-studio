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
| `QEMU_REF` | QEMU fork commit used for the Linux bundle | pinned SHA |
| `QEMU_REF_WINDOWS` | QEMU fork commit used for the Windows bundle (the `rebase-2` branch enables WHPX) | pinned SHA |
| `VGPU_REF_DEVELOPMENT` | `reims-vgpu` commit the development channel builds instead of `VGPU_REF` | Fellmonkey fork `feat/device-snapshot` head |
| `QEMU_REF_DEVELOPMENT` | QEMU commit the development channel builds instead of `QEMU_REF`/`QEMU_REF_WINDOWS` | Fellmonkey fork `feat/device-snapshot-vmstate` head |

The master and development channels depart from the steelbrain pins in
exactly one way: they build the Fellmonkey device-snapshot forks (library
snapshot API plus the QEMU VMState/WHPX suspend support; currently the
Fellmonkey `reims-vgpu` fork — upstream master plus the gated
capture-replay metal2vulkan pin and rt capture restore — with the merged
steelbrain QEMU) so suspend ships in the default channel while the
upstream PRs are in review (steelbrain/reims-vgpu#230,
steelbrain/reims-vgpu#236, steelbrain/qemu-reims-vgpu#30;
steelbrain/metal2vulkan#32/#33 merged). Patched keeps the pins above.
When the gated capture surface lands upstream, drop the fork-pointing
steps and restore the steelbrain pins as the defaults.

Manifest `capabilities` by channel and target (the launcher reads the
installed bundle's `manifest.json`; the published index does not carry
this list):

| Channel | `win64` | `linux64` | `win32-native-aio` |
|---|---|---|---|
| `master` | `host-drop`, `vm-suspend` | `host-drop`, `vm-suspend` | — (not emitted) |
| `development` | `host-drop`, `vm-suspend` | `host-drop`, `vm-suspend` | — (not emitted) |
| `patched` | `host-drop` | `host-drop` | — (not emitted) |

- `host-drop` is the drop-report handler in the engine window: at start a
  capable bundle receives `REIMS_HOST_DROP_URL`/`REIMS_HOST_DROP_TOKEN`
  and POSTs files dropped onto its window to the launcher bridge. Every
  build on both platforms ships that handler, so every channel advertises
  it.
- `vm-suspend` is advertised only where the device-snapshot support
  actually ships — the master/development fork builds above (QEMU
  VMState/WHPX suspend plus gated capture-replay). The `patched` channel
  keeps the steelbrain pins, whose graphics device blocks migration, so
  it advertises no `vm-suspend` and suspend stays unavailable there.
- Advertising `vm-suspend` declares that support; it does not decide
  exactness on a given GPU/host. At VM start the engine runs its own
  empirical capture-replay probe (five guarded copies) and keeps
  capture-replay only where it copies exactly. The launcher's Doctor
  `vm-suspend` finding reports only the probe's preconditions (capability
  advertised, GPU probed, no `METAL2VULKAN_CAPTURE_REPLAY` override); the
  probe at start is what decides.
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
`ENGINE_CAPABILITIES=vm-suspend` to `$GITHUB_ENV`; each manifest step in
`build-engines.yml` then unions `host-drop` onto it
(`${ENGINE_CAPABILITIES:+$ENGINE_CAPABILITIES }host-drop`), and
`generate-manifest.sh` splits the result into repeated `--capability`
flags for `make_manifest.py`, which deduplicates and sorts. On `patched`
the variable is unset, so the union is `host-drop` alone. A manifest step
must never set `ENGINE_CAPABILITIES` in its own `env:` — a step env entry
shadows `$GITHUB_ENV` and silently dropped `vm-suspend` from every
master/development manifest, leaving `host-drop` as the only capability.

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
| `patched` | opt-in | `engines-patched` | Pinned upstream plus `patches/*.patch` |

Only `engines-master` is published at the moment. The launcher falls back to
its `index.json` when another channel returns 404, so selecting an unpublished
channel cannot produce a catalog error.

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
channel's update. Because `patched` is unpublished (and fails while
`patches/` is empty, see Known gaps), subscribing to it currently never
produces an offer; it will start working unchanged once that channel
publishes.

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

## Triggers

| Trigger | Behaviour |
|---|---|
| `workflow_dispatch` | Builds; publishes only when `publish` is checked |
| Tag push `engines/**` | Builds and publishes |
| Weekly `schedule` | Compares watched inputs only; compiles when something changed and never publishes |

`decide` prints why a rebuild is or is not needed. Set `skip_unchanged` on a
manual run to get the same compare-only behaviour.

## What a build does

1. `decide` clones `VGPU_REF`, downloads `build-state.json` from the channel
   release and runs `scripts/ci/check_rebuild.py`. Its output (`rebuild`,
   `previous_revision`) gates the two compile jobs.
2. `clone-upstream.sh` checks out the pinned `reims-vgpu`, `QEMU_REF` (Linux) or
   `QEMU_REF_WINDOWS` (Windows) into `upstream/`.
3. The runner installs the engine packages, the pinned nightly and Python 3.12
   (needed by QEMU's meson).
4. `make qemu` builds the system emulator; `ninja` adds `qemu-img`.
5. `collect-bundle.sh` assembles `upstream/reims-vgpu/bundle/` (`bin/`,
   `firmware/`, `vaapi/`, `share/qemu/`, `licenses/`), asserts that the built
   QEMU advertises the engine devices, and reports the optional
   video-disable property and the VA-API driver. Newer upstream engines have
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
   `scripts/make_release_notes.py` builds a one-line-per-build timeline (build
   time, build id, commit count, range) for the GitHub release notes.

Only `publish-index` has `contents: write`. Both compile jobs run upstream code
with a read-only token.

## The patch queue

Every channel applies every `patches/*.patch` to the throwaway upstream checkout
with `git apply --check` first. Application is idempotent: a patch whose changes
are already present in the pinned checkout is skipped, so a future upstream
merge of the same fixes is a no-op instead of a conflict. The guard still fails
a `patched` run when `patches/` is missing or empty, so an unpatched engine can
no longer be published as `patched`. Both platforms run the same step.

The Windows WHPX fixes (throwaway-partition TSC probe, `WHvResetPartition`
guard) came from upstream `steelbrain/reims-vgpu-rebase-2` and are pinned via
`QEMU_REF_WINDOWS`; the queue is currently empty.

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
- `ref/vgpu`, `ref/qemu`, `ref/qemu_windows` — the requested revisions.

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
export ENGINE_CAPABILITIES="host-drop" # add vm-suspend only for a snapshot-fork checkout (master/development in CI)

bash scripts/ci/clone-upstream.sh
# install the distro packages listed in .github/workflows/build-engines.yml
bash scripts/ci/collect-bundle.sh
bash scripts/ci/build-layer.sh
bash scripts/ci/generate-manifest.sh
bash scripts/ci/pack.sh
```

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
- The `patched` channel exists for a future review gate and fails by design
  while the queue is empty.
- `scripts/ci/check_rebuild.py` should watch `engine-meta.toml`; it does not
  yet, so a change to that file alone does not trigger a rebuild.
