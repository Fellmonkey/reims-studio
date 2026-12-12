# Delivered Result

A Reims Studio release publishes a launcher, engine bundles and a JSON engine index. The user receives a portable folder that runs without compilation.

## Release artifacts

| Artifact | Description |
|---|---|
| `reims-studio-windows-x64.exe` | Windows x64 launcher, MSVC, UTF-8 and `longPathAware`, `asInvoker`, published as an executable file |
| `reims-studio-linux-x64.tar.gz` | Linux x64 launcher with the executable bit preserved, the bundled `reims-clip-tool` helper beside the launcher, the layer `.so` and its JSON, the `reims-studio.desktop` desktop entry, branded icons under `icons/`, and `LICENSE`/`NOTICE` |
| `SHA256SUMS` | Checksums of both platform files, merged by the single publish job (the only checksum asset; the autoupdater verifies against it) |

The GPU-selection layer (`VkLayer_reims_gpu_select`) is not a loose release
asset: the launcher points `VK_ADD_LAYER_PATH` at the engine bundle's `bin/`,
which carries its own copy, and the Linux tarball also packs the layer
inside the archive.
| Engine archives | Per OS, channel and pinned revision (`win64-<channel>-<revision>.tar.zst`, `linux64-...`); SHA256 in `index.json` |
| `index.json` | Available engines, checksums, supported macOS range |
| `build-state.json` | Last built upstream revisions per channel |
| Guest assets | OVMF, option ROM, OpenCore template, guest kexts (inside the engine bundle) |

Every launcher asset carries build provenance attested by
`actions/attest-build-provenance`; verify one with
`gh attestation verify <file> -R Fellmonkey/reims-studio`. `LICENSE` and
`NOTICE` travel inside the Linux tarball; the Windows launcher is a single
`.exe` asset.

`signatures.json` is a three-entry test fixture in `crates/core/tests/fixtures`; it is not a release artifact. A production crash-signature dictionary is planned.

## First-run flow

1. Start the launcher. The UI runs on the `vello-cpu` software renderer (no GPU required); `ui_booting.flag` is removed after three seconds.
2. Select the engine channel in `settings.toml`. Both hosts default to `master`, the only published release; other channels fall back to it when their release is absent.
3. Doctor runs automatically in the background on every start; the setup wizard still shows it as a step with inline fixes. Settings keeps a visible result card and a **Run host checks** button.
4. Create a VM. A thin 128 GiB disk goes directly on NVMe. RAM, vCPU count, resolution, HiDPI, MAC and USB IDs live in `vm.toml`.
5. Attach the macOS installer, boot with `ScanPolicy=983811`, then follow the mandatory Recovery checklist and the Post-Install steps.

## Post-Install checklist

- In Recovery Terminal run `defaults write "/Volumes/<Disk>/Library/Preferences/.GlobalPreferences" METAL_ERROR_MODE -int 5`.
- Use **Eject Installer** to detach the installer, switch `ScanPolicy` from `983811` to `983299`, and change OpenCore `Timeout` from `5` to `2` with `ShowPicker=true`.

## Diagnostics

The debug panel works over TCP QMP and unbuffered `stderr`. It provides shutdown, reset, kill, screendump, USB hotplug, Safe Mode, GPU isolation and verbose boot.

The dashboard shows a live VM preview from QMP screendump and three multi-state meters: RAM (guest reserved, system, available), CPU (guest vCPUs, busy, idle) and storage (VM disk, other files, free). GPU VRAM and shader counts are planned, not delivered.

Guest tools on the dashboard open the shared folder, copy its path and copy a bootstrap command that installs the clipboard agent in the guest. The guest bridge runs inside the launcher and synchronises the clipboard under the per-VM policy (text by default; files and images opt-in) in both directions; its badge reports a loopback health probe. The log reader shows 72 lines with deduplication, pause, a page slider and copy buttons, collapsed by default. No scrolling widget is used inside the log itself; the page scrolls as a whole. Logs stay in memory.

Diagnostics export (redacted zip, from About or `--cli diagnostics export`) is delivered; crash decoding is planned — the debug panel offers copy buttons. `SignatureCatalog` in `reims-core` describes the artifact format, but the launcher ships no release catalog and no decoder. Snapshots are internal `qemu-img` snapshots of `disk.qcow2`, not copies of OpenCore, OVMF variables or configuration.

## Known limitations

- `FAT32` is rejected. `exFAT` needs periodic compaction.
- Windows needs the VA-API module for video acceleration. Video encoding is unavailable on Windows; NVDEC is Linux-only.
- The launcher UI is software-rendered (`vello-cpu`); full-page scrolling is not smoothed.
- Kernel releases before 7.2 are rejected (udmabuf over large pages is malformed); AMD GPUs need `/dev/udmabuf` writable by the `kvm` group.
- The GPU selection layer is ignored when the launcher runs elevated.
- GPU driver bugs are tracked upstream, not fixed in the launcher.
- The `patched` channel applies `patches/*.patch`; the repository ships no patches yet, and the build fails while `patches/` is empty.

## Acceptance criteria

- A VM created on Windows boots on Linux from the same folder, with paths over 260 characters and Cyrillic names.
- macOS survives snapshot rollback with correct RTC and HTTPS.
- QCOW2 compaction is a guarded launcher action (stopped VM only; refuses linked overlays, snapshots and low free space, preserving qcow2 options and verifying the result).
- No orphaned `reims-vgpu-compile` processes remain after shutdown.
- The log buffer keeps the UI responsive after a GPU crash, and deduplicates repeating lines.