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

Our goal is a **predictable, cross-platform macOS VM manager** without runtime bloat — in four pictures:

<p align="center">
  <img src="crates/app/assets/reims-overview-architecture.svg" alt="Overview 1 of 4 — how it works: the Studio launcher (native UI, Doctor checks and guided wizard, checked engines, QEMU + reims-vgpu translating macOS Metal to Vulkan on the real GPU with an SVGA fallback, headless CLI) talks to a token-authenticated guest bridge (policy-gated clipboard channel, host-drop endpoint, WebDAV shared folder, port forwards); inside macOS an embedded Rust guest-agent applies the clipboard (pasteboard or straight into the front Finder folder / Desktop), shows an overlay transfer journal, queues input and supervises the share mount" width="100%">
</p>

<p align="center">
  <img src="crates/app/assets/reims-overview-vm.svg" alt="Overview 2 of 4 — the VM, managed end to end: Doctor checks virtualization, RAM, GPU and Vulkan up front (naming missing Linux packages) with one-click fixes and an automatic SVGA fallback; prebuilt SHA-256-verified engine bundles with resumable downloads and dashboard update offers; a Machines page for every VM folder with snapshots and suspend/resume; disk resize and compaction, a live dashboard and redacted diagnostics export" width="100%">
</p>

<p align="center">
  <img src="crates/app/assets/reims-overview-guest.svg" alt="Overview 3 of 4 — wired into your desktop: clipboard sync with per-VM policies (text by default, files and PNG opt-in, original names preserved, Finder-style copy suffixes on collisions); drag and drop onto the Studio window into share/incoming or engine host-drop straight into the front Finder folder, Desktop or app, confirmed in the overlay journal; a WebDAV share at ~/ReimsShare plus port-forward presets (SSH 127.0.0.1:2222, SMB, Screen Sharing) with no TAP driver; key remapping, an off-by-default IME bridge and CLI guest input" width="100%">
</p>

<p align="center">
  <img src="crates/app/assets/reims-overview-portable.svg" alt="Overview 4 of 4 — portable, lightweight, yours: one folder moves between Windows (WHPX) and Linux (KVM) with no installer, registry edits or background services, and the macOS installer comes from Apple; a Rust/iced CPU-rendered UI at ~13 MB with ~16 MB idle RAM and no Electron/WebView runtime; seven interface languages including right-to-left Arabic; tray controls with close-to-tray, verified autoupdate with a kill-switch, and a headless CLI in the same binary" width="100%">
</p>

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

## Spread the word

If Reims Studio proved useful, the most helpful thing you can do is tell someone: post about it, recommend it to a friend wrestling with a macOS VM, or star the repo so others stumble onto it. There is no marketing budget here — word of mouth is the whole thing. Thank you!

## Acknowledgments

Built on top of [**reims-vgpu**](https://github.com/steelbrain/reims-vgpu) and [**metal2vulkan**](https://github.com/steelbrain/metal2vulkan) by steelbrain, alongside **QEMU** and **OpenCore**.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Contributor License Agreement](CLA.md)

## License

Licensed under [Apache-2.0](LICENSE). See [NOTICE](NOTICE).
