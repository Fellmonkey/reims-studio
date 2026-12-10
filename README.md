# <img width="32" height="32" align="absmiddle" alt="Reims Studio logo" src="https://github.com/user-attachments/assets/e91d7958-9525-4c4a-8185-01efdebfce9c" /> Reims Studio

<p align="center">
  <img src="crates/app/assets/reims-banner.svg" alt="Reims Studio banner" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Fellmonkey/reims-studio/releases/latest"><img src="https://img.shields.io/github/v/release/Fellmonkey/reims-studio?style=flat-square" alt="Latest Release"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%7C%20Linux%20x86__64-0078D6?style=flat-square" alt="Platforms">
  <a href="https://github.com/steelbrain/reims-vgpu"><img src="https://img.shields.io/badge/vGPU-reims--vgpu-orange?style=flat-square" alt="Powered by reims-vgpu"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-green?style=flat-square" alt="License"></a>
</p>

**Run GPU-accelerated macOS Tahoe on Windows and Linux — portable and prebuilt, with a lightweight native UI that needs no GPU at all.**

Reims Studio is a portable Rust launcher for GPU-accelerated macOS Tahoe on Windows and Linux, built on [**reims-vgpu**](https://github.com/steelbrain/reims-vgpu), [**metal2vulkan**](https://github.com/steelbrain/metal2vulkan) and QEMU. Prebuilt, verified engines — no compilation, no browser runtime — and macOS graphics translated from Metal to Vulkan on your real GPU instead of being emulated on the CPU. The launcher itself is a ~13 MB native binary that renders on the CPU and idles at ~16 MB RAM, so your GPU stays reserved for the guest.

**Download the latest ([release](https://github.com/Fellmonkey/reims-studio/releases/latest)):**
- **Windows (x64):** [`reims-studio-windows-x64.exe`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-x64.exe) (~13 MB)
- **Linux (x86-64):** [`reims-studio-linux-x64.tar.gz`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.tar.gz) (~8 MB)
<p align="center">
  <img width="2196" height="1212" alt="Reims Studio UI (Dark and Light themes)" src="https://github.com/user-attachments/assets/59c0d5d5-b0a0-44ac-b5d5-5a559bf69bc9" />
</p>

<p align="center">
  <a href="https://youtu.be/kT5OvJIgq9Y"><img width="640" alt="Watch: Run GPU-Accelerated macOS on Windows & Linux — uncut 6-minute setup" src="https://img.youtube.com/vi/kT5OvJIgq9Y/maxresdefault.jpg" /></a>
</p>

<p align="center"><b>▶ <a href="https://youtu.be/kT5OvJIgq9Y">Watch the uncut 6-minute setup on YouTube</a></b> — download to a running macOS Tahoe VM, no cuts.</p>

## Why Reims Studio?

Our goal is a **predictable, cross-platform macOS VM manager** without runtime bloat:

- **Cross-platform & truly portable (Windows + Linux):** One self-contained folder—no installer, no registry edits. Move the same VM folder between Windows (`WHPX`) and Linux (`KVM`), or to another PC.
- **macOS graphics, natively accelerated:** Through metal2vulkan, macOS Metal calls are translated to Vulkan and executed on your actual GPU — apps and games stay smooth instead of crawling through software rendering. No compatible GPU? The built-in `VMware SVGA` safe mode still boots the system, just slower.
- **Lightweight native UI, no Electron — and no GPU either:** Written in Rust on iced 0.15 with the `vello-cpu` software renderer — no browser runtime, no WebView2, and no GPU adapter required to open the window. Measured idle RAM dropped from 243–250 MB (previous GPU-rendered build) to ~16 MB private bytes, and the Windows executable slimmed from 16 MB to 13 MB. Full-page scrolling is intentionally not smoothed on the software renderer (it felt like swimming); bounded scroll areas stay smooth.
- **No compilation, ever:** Prebuilt engine bundles (~44 MB Windows / ~39 MB Linux) download from GitHub Releases and are SHA-256 verified before launch — and when your engine's channel publishes a newer build, the dashboard offers it (Master by default; other channels opt-in in Settings).
- **Built-in Doctor & Safe Fallback:** Checks virtualization, memory, GPU, and Vulkan 1.3 support up front—plus Linux-specific probes like the `libxkbcommon-x11` library and `kvm.ignore_msrs`—offering one-click host fixes and an automatic `VMware SVGA` fallback if your GPU isn't supported yet.
- **VM lifecycle tools:** Suspend and resume the whole VM (on engines that advertise it), internal disk snapshots (list / create / restore / delete), in-place disk compaction, a live dashboard with VM screen preview, resource meters and logs, and a redacted diagnostics bundle export when something breaks.
- **Guest integration:** Bidirectional clipboard sync (text, files and PNG images), a shared folder over WebDAV mounted in the guest at `~/ReimsShare` (drag files onto the window to drop them in, plus optional extra named folders), macOS-style key remapping for CLI-sent chords, and one-click guest-tools bootstrap.
- **Reach the guest from the host network:** Optional port forwards into the guest over user networking — SSH (`127.0.0.1:2222`, this PC only), file sharing and Screen Sharing — no second network card, tap interface or host driver.
- **Headless CLI:** The whole surface is scriptable without opening the window — `doctor`, `vm start|stop|suspend|resume`, `snapshot …`, `compact`, `shot`, raw `qmp`, guest input (`key`/`type`/`click`/`drag`), with `--json` output. Against a running GUI, commands are served over a per-folder pipe (a second launch focuses the window instead).
- **Speaks your language:** The full interface — wizard, dashboard, Doctor, tray, logs — renders in English, Russian, Spanish, French, German, Brazilian Portuguese and Arabic (with right-to-left mirroring), picked from the welcome screen.
- **Stays out of the way:** Verified GitHub autoupdate with progress (kill-switch in Settings), a system tray with Start/Stop/Suspend per VM state and optional close-to-tray, and no background services — everything lives in the portable folder.

## Quick Start

1. **Download and run** [`reims-studio-windows-x64.exe`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-x64.exe) in any folder on Windows, or extract [`reims-studio-linux-x64.tar.gz`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.tar.gz) on Linux (`chmod +x reims-studio && ./reims-studio`). The [6-minute uncut setup video](https://youtu.be/kT5OvJIgq9Y) walks through the whole flow.
2. **Run Doctor:** On launch, built-in probes check virtualization, memory, GPU, and Vulkan 1.3 support (on Linux, a missing `libxkbcommon-x11` is named with its package), offering one-click host fixes.
3. **Follow the 5-step wizard:** Pick a prebuilt engine bundle, download macOS directly from Apple, and use guided VM sizing (or adjust resources manually).
4. **Boot & finish Recovery:** OpenCore, disk, firmware, and the Recovery checklist are handled for you, with dashboard telemetry and Guest Tools available once booted.

## CLI

Everything the GUI does is available headlessly from the same binary (`--cli`, plus `--json` and `--portable=<folder>` flags):

```console
reims-studio --cli doctor
reims-studio --cli vm status --json
reims-studio --cli vm start
reims-studio --cli snapshot list
reims-studio --cli shot ~/screen.png
reims-studio --cli diagnostics export    # redacted zip into reports/
reims-studio --check                     # verify engine + rendered QEMU command, no display
```

## Requirements

The launcher's sizing presets are **recommendations**, not hard limits—you can tune VM resources freely down to the minimum:

- **OS:** Windows 10/11 (x64) or Linux x86-64 (`glibc 2.35+` / Ubuntu 22.04+)
- **Linux GUI library:** `libxkbcommon-x11` is needed for the window to open (`libxkbcommon-x11-0` on Debian/Ubuntu); Doctor names the package when it is missing
- **CPU:** Hardware virtualization enabled in BIOS (`WHPX` on Windows, `KVM` on Linux)
- **RAM:** **2 GB minimum** (8–16 GB recommended for smoother macOS multitasking)
- **Storage:** 60+ GB of free disk space recommended for the VM disk and Apple installer
- **GPU (for the guest):** Vulkan 1.3-capable GPU (discrete or integrated) for hardware acceleration; otherwise falls back to `VMware SVGA`. The launcher's own UI is software-rendered and needs no GPU.

*Verified hosts: **Windows 10** on an **Intel Pentium Gold 7505** (using its **integrated UHD graphics**, 2 GB RAM minimum tested) and **Windows 11** on an **AMD Ryzen 7 5800X**.*

## FAQ

**Does it touch my system?**
No. Reims Studio runs from a portable folder with no installation, background services, or registry changes. Administrator privileges are requested only for optional host fixes you explicitly approve.

**What do I need for GPU acceleration?**
For the guest: a Vulkan 1.3-capable GPU (most modern discrete GPUs and newer integrated graphics). metal2vulkan translates macOS graphics to Vulkan on it, so acceleration depends on that GPU — older or unsupported GPUs still boot via the built-in `VMware SVGA` safe mode. The launcher's own interface needs no GPU at all: it is software-rendered on the CPU (~16 MB idle), which leaves the GPU free for the guest and any host workload.

**Can I script it?**
Yes — see [CLI](#cli) above. Commands run against the running GUI instance when one is open, or in-process when it isn't.

**What about macOS licensing?**
Reims Studio does not distribute any Apple files; installers are downloaded directly from Apple by your machine. Apple's macOS EULA permits virtualization only on Apple-branded hardware—please ensure your usage complies with applicable terms.

## Documentation

Technical architecture, engine builds, and troubleshooting live in [docs](docs/README.md). Changes are tracked in the [Changelog](CHANGELOG.md).

## Acknowledgments

Built on top of [**reims-vgpu**](https://github.com/steelbrain/reims-vgpu) and [**metal2vulkan**](https://github.com/steelbrain/metal2vulkan) by steelbrain, alongside **QEMU** and **OpenCore**.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Contributor License Agreement](CLA.md)

## License

Licensed under [Apache-2.0](LICENSE). See [NOTICE](NOTICE).
