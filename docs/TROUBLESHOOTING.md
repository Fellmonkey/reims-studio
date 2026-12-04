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
| `wgpu` unavailable | Use a 24-bit desktop; 16-bit RDP keeps `tiny-skia` but disables `wgpu` |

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
| Launcher UI freezes while reading logs | Keep `tiny-skia` active and use the single deduplicated text block |

The VM disk can be rolled back with a snapshot. A snapshot covers `disk.qcow2` only; OVMF variables and `vm.toml` are not included. Compacting a QCOW2 image has no launcher command yet: use `qemu-img convert` from the engine bundle while the VM is stopped.

## Recovery checklist will not go away

After the VM is created the wizard shows the mandatory Recovery steps on the same Configure step (erase the largest `QEMU HARDDISK Media` as APFS, then reinstall macOS). The wizard stays there until you press **Continue to macOS installer**; this is intentional, not a stuck button.

## Missing DLL or GLIBC error

These errors mean the engine bundle does not match the host. Use an official release for your platform rather than a locally assembled bundle. On Linux, a `GLIBC_2.xx not found` message indicates a bundle built for a newer distribution.

## Reporting a problem

The launcher has no one-click report export yet. In the debug panel, use **Copy page** for the current log block, and attach the active `vm.toml`, the engine `manifest.json` and the exact commands you ran. Do not attach tokens from `settings.toml` or the guest bridge.

CI runs the same launcher headlessly: `reims-studio --check` prints the selected engine, ABI, channel, QEMU command length and VM directory, and `--e2e` also re-hashes the engine archive. Both are useful evidence in a report.