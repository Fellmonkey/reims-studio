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

**Run GPU-accelerated macOS Tahoe on Windows and Linux — portable, prebuilt, zero UI overhead.**

Reims Studio is a cross-platform Rust launcher built around [**reims-vgpu**](https://github.com/steelbrain/reims-vgpu) and QEMU. Instead of compiling toolchains on your machine or shipping a heavy browser runtime, it delivers verified prebuilt engines, built-in system diagnostics, and a native `tiny-skia` UI that leaves every megabyte of RAM and VRAM to your VM.

**Download the latest ([release](https://github.com/Fellmonkey/reims-studio/releases/latest)):**
- **Windows (x64):** [`reims-studio-windows-x64.exe`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-x64.exe)
- **Linux (x86-64):** [`reims-studio-linux-x64.tar.gz`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.tar.gz)
<p align="center">
  <img width="2196" height="1212" alt="Reims Studio UI (Dark and Light themes)" src="https://github.com/user-attachments/assets/59c0d5d5-b0a0-44ac-b5d5-5a559bf69bc9" />
</p>

## Why Reims Studio?

Our goal is a **predictable, cross-platform macOS VM manager** without runtime bloat:

- **Cross-platform & truly portable (Windows + Linux):** One self-contained folder—no installer, no registry edits. Move the same VM folder between Windows (`WHPX`) and Linux (`KVM`), or to another PC.
- **0% GPU & ~15–25 MB RAM footprint:** Unlike Electron/WebView2 launchers, the native Rust + `tiny-skia` interface uses zero VRAM (critical for 4 GB GPUs) and stays responsive even over 16-bit Remote Desktop.
- **No compilation, ever:** Prebuilt engine bundles (~41 MB Windows / ~36 MB Linux) download from GitHub Releases and are SHA-256 verified before launch.
- **Built-in Doctor & Safe Fallback:** Checks virtualization, memory, GPU, and Vulkan 1.3 support up front—offering one-click host fixes and an automatic `VMware SVGA` fallback if your GPU isn't supported yet.

## Quick Start

1. **Download and run** [`reims-studio-windows-x64.exe`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-x64.exe) in any folder on Windows, or extract [`reims-studio-linux-x64.tar.gz`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.tar.gz) on Linux (`chmod +x reims-studio && ./reims-studio`).
2. **Run Doctor:** On launch, built-in probes check virtualization, memory, GPU, and Vulkan 1.3 support, offering one-click host fixes.
3. **Follow the 5-step wizard:** Pick a prebuilt engine bundle, download macOS directly from Apple, and use guided VM sizing (or adjust resources manually).
4. **Boot & finish Recovery:** OpenCore, disk, firmware, and the Recovery checklist are handled for you, with dashboard telemetry and Guest Tools available once booted.

## Requirements

The launcher's sizing presets are **recommendations**, not hard limits—you can tune VM resources freely down to the minimum:

- **OS:** Windows 10/11 (x64) or Linux x86-64 (`glibc 2.35+` / Ubuntu 22.04+)
- **CPU:** Hardware virtualization enabled in BIOS (`WHPX` on Windows, `KVM` on Linux)
- **RAM:** **2 GB minimum** (8–16 GB recommended for smoother macOS multitasking)
- **Storage:** 60+ GB of free disk space recommended for the VM disk and Apple installer
- **GPU:** Vulkan 1.3-capable GPU (discrete or integrated) for hardware acceleration; otherwise falls back to `VMware SVGA`

*Verified hosts: **Windows 10** on an **Intel Pentium Gold 7505** (using its **integrated UHD graphics**, 2 GB RAM minimum tested) and **Windows 11** on an **AMD Ryzen 7 5800X**.*

## FAQ

**Does it touch my system?**
No. Reims Studio runs from a portable folder with no installation, background services, or registry changes. Administrator privileges are requested only for optional host fixes you explicitly approve.

**What do I need for GPU acceleration?**
A Vulkan 1.3-capable GPU (most modern discrete GPUs and newer integrated graphics). Older or unsupported GPUs still boot via the built-in `VMware SVGA` safe mode.

**What about macOS licensing?**
Reims Studio does not distribute any Apple files; installers are downloaded directly from Apple by your machine. Apple's macOS EULA permits virtualization only on Apple-branded hardware—please ensure your usage complies with applicable terms.

## Documentation

Technical architecture, engine builds, and troubleshooting live in [docs](docs/README.md). Changes are tracked in the [Changelog](CHANGELOG.md).

## Acknowledgments

Built on top of [**reims-vgpu**](https://github.com/steelbrain/reims-vgpu) by steelbrain, alongside **QEMU** and **OpenCore**.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Contributor License Agreement](CLA.md)

## License

Licensed under [Apache-2.0](LICENSE). See [NOTICE](NOTICE).
