# Troubleshooting (User Guide)

## Doctor shows a blocker

The first setup step is **Doctor**. It reports every host finding with a level (`ok`, `warning`, `blocker`) and, where one exists, an inline fix. Press **Re-run checks** after changing the host; results are never cached between runs.

| Finding | Fix |
|---|---|
| Virtualization off or `Pending Reboot` | Enable VT-x/AMD-V (or Windows Hypervisor Platform), reboot, re-run Doctor |
| Virtualization "could not be confirmed" | The firmware flag could not be read; check VT-x/AMD-V in BIOS, then re-run Doctor. If hypervisor features already work, this warning is safe to acknowledge |
| Less than 4 GiB available memory | Advisory only: close other apps before starting the VM; the guest can still run with less RAM |
| Catalog refresh `http status: 404` | Only `engines-master` is published; set `channel = "master"` in `settings.toml`. The launcher also retries master when an unpublished channel returns 404 |
| `/dev/kvm` or `/dev/udmabuf` not accessible | Add your user to the `kvm` group, reload the session |
| No `vulkaninfo` | Optional: install the Vulkan SDK so Doctor can list GPUs |
| `libxkbcommon-x11.so.0` missing (Linux) | Install it — Debian/Ubuntu: `sudo apt install libxkbcommon-x11-0`. The base `libxkbcommon.so.0` does not satisfy winit's loader; Doctor names the package as a blocker instead of the GUI panicking |

On Windows the firmware flag, the CPU's virtualization extensions and a running hypervisor are three separate readings. Some firmware reports the flag as off even when VT-x/SVM works, and a disabled Windows Hypervisor Platform does not mean virtualization is off in BIOS. Doctor only blocks when the host proves virtualization is unavailable; otherwise it warns and lets you acknowledge the finding.

Toasts in the corner summarize the last action; they are not a log. The full record is the debug panel's log block.

## Black screen or crash right after starting the VM

Use **layer isolation**, from the outside in.

1. Enable **Safe Mode** (`vmware-svga`, 1080p maximum).
   - If macOS still does not boot, the problem is not graphics. Check the Doctor findings, try removing `,enforce` or changing the CPU model, and boot verbose to see where startup stops. Also verify that OVMF code and variables form a matching pair and that `ScanPolicy` is `983811` during installation.
   - If Safe Mode boots but the normal mode fails, the problem is in the GPU/Vulkan/driver layer.
2. Check that the VM uses a fixed `q35` topology with `max-ram-below-4g=1G`, a paired OVMF firmware and the engine ROM from the active bundle. On Linux with AMD GPUs, `/dev/udmabuf` must be writable by the `kvm` group.
3. Run once in **GPU isolation mode** (`lavapipe`).
   - If it works there but fails on the physical card, the fault is in the GPU driver or shader translation.
   - If two GPUs are present and the wrong one is selected, set `gpu_select = "VID:DID"` in the settings screen (this enables `VkLayer_reims_gpu_select`), or clear it and check the Vulkan loader selection in a diagnostic log. The layer is ignored under UAC elevation.

Crash signatures are not decoded in the launcher: `SignatureCatalog` exists in `reims-core` as a contract, but no release catalog or decoder ships. Attach the relevant log lines instead.

## macOS installed but behaves incorrectly

| Symptom | Check |
|---|---|
| Black screen or broken wallpaper after Tahoe | Apply `METAL_ERROR_MODE -int 5` again in Recovery |
| Intermittent network / DHCP on macOS 26/27 | The network device must keep `ctrl_vq=off` |
| No sound, or Safari / YouTube reports an error | Two sound devices must be present and audio must not be muted in the guest |
| Host CPU at 1000–1600% idle | CPU topology must use `threads=1` |
| Slow disk on Windows | Add the VM folder to Defender exclusions; avoid `FAT32`, compact `exFAT` images periodically |
| Launcher UI freezes while reading logs | The UI is software-rendered (`vello-cpu`); use the single deduplicated text block |
| Files dropped into the host `share/` do not appear in the guest `~/ReimsShare` | The guest agent syncs over HTTP when the kernel WebDAV mount is unavailable headlessly; give it a few seconds, then check the `sync_downloaded`/`sync_uploaded` counters in the bridge network report. A file edited on both sides counts as a conflict and the host copy wins on download (the guest edit is overwritten; watch `sync_conflicts`) |
| Clipboard files/images do not sync (text is fine) | Typed clipboard needs files/images enabled in the clipboard policy (`[clipboard]` in vm.toml); host→guest files land in `~/ReimsClipboard-<id>/` in the guest (not `~/Downloads`, which TCC blocks for the launchd agent). The bridge network report's `typed_files_*`/`typed_image_*` counters show whether applies succeeded. In the guest, the Reims overlay panel (when present) shows the same counters plus the reject reason per clipboard event (`policy-files-off`, `too-large`, `bad-name`, …); guest file names keep their original spelling in the panel event |
| Guest overlay panel does not appear | The panel helper (`overlayd`) is an x86_64 binary embedded in the launcher, so arm64 guests run without it; it also stays hidden before login and on the lock screen while sync continues. Check `~/.local/share/reims/overlay.conf` (`show_on_start=1`) and that `~/.local/share/reims/overlayd` is executable — killing it (`pkill -x overlayd`) only hides it until the agent restarts it on its next check; `chmod -x` on the binary turns it off for good. Panel appearance, position (`position=`) and click-through are covered in ARCHITECTURE.md, "Guest overlay" |
| Guest agent stalls right after installing ("guest-agent" network prompts) | The compiled agent is a separate app identity to macOS TCC: on first run it asks for Local Network access ("find devices on local networks") and, when the share mount is first touched, for network-volume access. Before the release with stable signing, those prompts may reappear after every guest-agent update; from that release on they should appear only once, when you move to the stably-signed build (and again if the signing certificate is rotated, roughly every 10 years). Click **Allow** on both — until then the agent's bridge calls hang and sync counters freeze, while the overlay panel stays hidden |
| Guest clipboard sync is dead after an update | The guest agent is the compiled `guest-agent` binary (LaunchAgent `studio.reims.clip-agent`); its stderr lands in `/tmp/reims-clip-agent.err.log` in the guest and its state stays in `~/.local/share/reims/`. If the launcher reports the agent binary is "not bundled in this build", the launcher was built without the embedded guest binaries — use an official release build. Rollback after a bad update is reinstalling the previous launcher release |
| Queued unicode typing does nothing | Typing goes through a staged paste (the launcher presses Cmd+V over QMP), so no Accessibility grant is needed; if the staged paste is never confirmed the agent falls back to System Events keystrokes, which do need Accessibility — either way failures count up in `input_failed` in the network report instead of failing silently |
| `~/ReimsShare` in the guest is a symlink | By design: it points at the live WebDAV mount node, or at the HTTP-synced fallback directory when the mount is unreachable (the agent flips it back and drains the fallback first). `~/Desktop/ReimsShare` links to the same canonical path |

The VM disk can be rolled back with a snapshot. A snapshot covers `disk.qcow2` only; OVMF variables and `vm.toml` are not included. Compacting a QCOW2 image is a guarded launcher action (Snapshots card or `--cli compact`, stopped VM only).

## Recovery checklist will not go away

After the VM is created the wizard shows the mandatory Recovery steps on the same Configure step (erase the largest `QEMU HARDDISK Media` as APFS, then reinstall macOS). The wizard stays there until you press **Continue to macOS installer**; this is intentional, not a stuck button.

## Missing DLL or GLIBC error

These errors mean the engine bundle does not match the host. Use an official release for your platform rather than a locally assembled bundle. On Linux, a `GLIBC_2.xx not found` message indicates a bundle built for a newer distribution.

## Reporting a problem

Export a diagnostics bundle: **About → Export diagnostics bundle** in the GUI, or `reims-studio --cli diagnostics export [path.zip]` headlessly (default: `reports/` in the portable folder). The zip contains the summary, Doctor findings, known log-signature findings, and the VM config when readable, plus tailed logs — the GUI export adds the in-memory launcher log alongside the on-disk launch/QEMU/serial logs, while the CLI export packs only those on-disk logs. Redaction before packing covers recognized secret keys/values and known roots (portable-folder and home paths, bridge and authorization tokens, MAC/UUID/serial-like values); still glance through the bundle before posting it publicly. The shorter `Copy diagnostics` text on the same screen is redacted the same way. Still attach the exact commands you ran, and never attach `settings.toml` tokens or the guest bridge token.

CI runs the same launcher headlessly: `reims-studio --check` prints the selected engine, ABI, channel, QEMU command length and VM directory, and `--e2e` also re-hashes the engine archive. Both are useful evidence in a report.