# Changelog

All notable changes to Reims Studio are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## Process

- `Unreleased` collects user-visible changes as they land. Add an entry in the
  same pull request that changes behaviour; a change without an entry is
  incomplete.
- A release moves the `Unreleased` entries under `## [<version>] - <date>` and
  keeps the file exactly as it will be published in the repository.
- GitHub release notes for the launcher are generated from `v<version>` tags by
  `.github/workflows/release-app.yml`; they are a summary, this file is the
  record. Engine notes are generated per channel by `scripts/make_changelog.py`
  and published with the `engines-<channel>` release, not here.
- Versions are compared by tag, so the tag must be `v<major>.<minor>.<patch>`
  without a second `v`.

## [Unreleased]

### Added

- `docs/ENGINE.md`: how the engine factory is triggered, the required
  repository variables, channel and tag naming, local reproduction and the
  `build-state.json` contract.
- `SECURITY.md` and a private reporting link in the issue chooser.
- `CHANGELOG.md` (this file) and the policy above.
- Nightly workflow for ignored GPU, network and binary tests.
- MSRV, script, workflow and Python gates in CI, and a smoke test that runs the
  published launcher against a generated portable folder.
- Build provenance attestations for release assets.
- `docs/UI_STYLE.md`: the UI contract (stack, tokens, typography, layout
  rules, components, verification). `CONTRIBUTING.md` now requires UI changes
  to follow it and to attach dark/light screenshots.

### Changed

- `cargo deny check` is the only advisory source; `cargo audit` and
  `.cargo/audit.toml` are retired so the ignore lists cannot diverge.
- Release artifacts: the Windows launcher keeps its `.exe` suffix, the Linux
  launcher ships as `reims-studio-linux-x64.tar.gz`, checksums are merged into
  one `SHA256SUMS`, and `LICENSE`/`NOTICE` travel with the binaries.
- Releases are created by a single publish job; the two build legs no longer
  race and no longer hold a write token.
- Actions are pinned to commit SHAs and updated by grouped dependabot pull
  requests.
- The engine `patched` channel fails when `patches/` is empty instead of
  publishing an unpatched engine.
- Version strings are normalized once per release, so tag pushes (`v1.2.3`) and
  manual dispatches (`1.2.3`) behave identically.

### Fixed

- Doctor no longer infers firmware virtualization from the Windows Hypervisor
  Platform feature. It reads the firmware flag, the CPU's VM extensions and a
  running hypervisor separately, so a PC with VT-x/SVM enabled is not told to
  change its BIOS settings. An unreadable flag is a warning, not a blocker.
- Less than 4096 MiB of available memory is an advisory warning instead of a
  startup blocker.
- Removed the `intel_uhd` Doctor warning and the automatic video-decode disable.
  Upstream reims-vgpu #142 is closed as completed: the affected apple-gfx
  decoder path no longer exists, so decoding stays enabled on Intel hosts.
- Catalog refresh no longer 404s on the default Windows configuration. Both
  hosts default to `master`, and a 404 from an unpublished channel retries the
  published `engines-master/index.json`. Fetch errors now name the URL.
- Engine releases are cumulative. Each build adds its archives and a
  `CHANGELOG-<build-id>.md` asset; `index.json` keeps earlier builds instead of
  replacing them. Engine ids use a readable UTC stamp (`win64-master-20261202T180000Z`)
  instead of a commit hash, and `scripts/make_release_notes.py` aggregates every
  per-build changelog into the GitHub release notes so the commit range from the
  previous build is always visible.
- The engine build state records `build_id`, and the changed `engine_id` format
  is covered by Python and Rust contract tests.
- Added an ignored end-to-end test that walks the setup wizard from Welcome to
  VM creation against a real unpacked engine bundle
  (`REIMS_E2E_PORTABLE_ROOT`).

## [1.0.0] - 2026-11

### Added

- Portable launcher for macOS Tahoe on Windows and Linux: iced 0.14 UI on
  `tiny-skia`, seven-step setup wizard with a mandatory Doctor and Recovery
  checklist, engine manager, debug panel (QMP, `stderr`, Safe Mode, GPU
  isolation) and headless `--check` / `--e2e` modes.
- Engine factory producing pinned `reims-vgpu` + QEMU bundles per channel
  (`master`, `development`, `patched`) with `manifest.json`, `index.json` and
  `build-state.json`.
- Guest bridge for file transfer and clipboard sync on the SLIRP gateway.

### Known limitations

- Video encoding is unavailable on Windows; NVDEC is Linux-only.
- GPU VRAM and shader-count telemetry, crash decoding and report export are
  planned, not delivered.
- QCOW2 compaction is not part of the launcher.
