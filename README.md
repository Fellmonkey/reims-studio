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

Reims Studio is a portable Rust launcher for GPU-accelerated macOS Tahoe on Windows and Linux, built on [**reims-vgpu**](https://github.com/steelbrain/reims-vgpu), [**metal2vulkan**](https://github.com/steelbrain/metal2vulkan) and QEMU. Prebuilt, verified engines — no compilation, no browser runtime — and macOS graphics translated from Metal to Vulkan on your real GPU instead of being emulated on the CPU. The launcher itself is a ~16 MB native binary that renders on the CPU and idles at ~64 MB working set (~44 MB on the setup wizard), so your GPU stays reserved for the guest.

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
  <img src="crates/app/assets/reims-overview-vm.svg" alt="Overview 2 of 4 — the VM, managed end to end: Doctor checks virtualization, RAM, GPU and Vulkan up front (naming missing Linux packages) with one-click fixes for the fixable findings and an automatic SVGA fallback; prebuilt SHA-256-verified engine bundles with resumable downloads and dashboard update offers; a Machines page for every VM folder with snapshots, suspend/resume and copy-on-write clones; disk resize and compaction, raw host-disk passthrough, a live dashboard and redacted diagnostics export" width="100%">
</p>

<p align="center">
  <img src="crates/app/assets/reims-overview-guest.svg" alt="Overview 3 of 4 — wired into your desktop: clipboard sync with per-VM policies (text by default, files and PNG opt-in, original names preserved, Finder-style copy suffixes on collisions); drag and drop onto the Studio window into share/incoming or engine host-drop straight into the front Finder folder, Desktop or app, confirmed in the overlay journal; a WebDAV share at ~/ReimsShare plus port-forward presets (SSH 127.0.0.1:2222, SMB, Screen Sharing); three network modes per VM — NAT, a true bridge to a wired uplink (TAP-Windows or Npcap on Windows, kernel TAP on Linux) and network-off with a management link; key remapping, an off-by-default IME bridge (Windows), CLI guest input and an MCP server (27 tools) for agent clients" width="100%">
</p>

<p align="center">
  <img src="crates/app/assets/reims-overview-portable.svg" alt="Overview 4 of 4 — portable, lightweight, yours: one folder moves between Windows (WHPX) and Linux (KVM) with no installer, registry edits or background services, and the macOS installer comes from Apple; a folder move is healed by boot auto-repair or `data migrate`, which copies the whole data folder to a new home and rewrites the generated paths; a Rust/iced CPU-rendered UI at ~16 MB with ~64 MB idle working set and no Electron/WebView runtime; seven interface languages including right-to-left Arabic; tray controls with close-to-tray where the desktop provides a tray host, verified autoupdate with a kill-switch, and a headless CLI in the same binary" width="100%">
</p>

## Quick Start

1. **Download and run** [`reims-studio-windows-x64.exe`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-x64.exe) in any folder on Windows, or extract [`reims-studio-linux-x64.tar.gz`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.tar.gz) on Linux (`chmod +x reims-studio && ./reims-studio`). The [6-minute uncut setup video](https://youtu.be/kT5OvJIgq9Y) walks through the whole flow.
2. **Run Doctor:** On launch, built-in probes check virtualization, memory, GPU, and Vulkan 1.3 support (on Linux, a missing `libxkbcommon-x11` is named with its package), offering one-click host fixes for the fixable findings.
3. **Follow the 5-step wizard:** Pick a prebuilt engine bundle, download macOS directly from Apple, and use guided VM sizing (or adjust resources manually).
4. **Boot & finish Recovery:** OpenCore, disk, firmware, and the Recovery checklist are handled for you, with dashboard telemetry and Guest Tools available once booted.

## CLI

Everything the GUI does is available headlessly from the same binary (`--cli`, plus `--json` and `--portable=<folder>` flags) — with one caveat: `vm autoinstall start|resume` spawn their worker inside the running GUI process, so they require a launched GUI (a direct headless invocation refuses; `status`/`stop`/`pause`/`preflight` work without one, reading the checkpoint):

```console
reims-studio --cli doctor
reims-studio --cli vm status --json
reims-studio --cli vm start
reims-studio --cli vm create my-vm --cpus 4 --memory 8G --start
reims-studio --cli vm import <name> --disk ~/old.qcow2
reims-studio --cli vm set --cpus 8                 # edits vm.toml (--vm picks the VM)
reims-studio --cli vm clone                        # copy-on-write overlay clone
reims-studio --cli vm provision --full-name "Ada Lovelace" --account ada \
    --password-stdin --agree-sla                   # offline first-boot image
reims-studio --cli vm autoinstall status           # start/resume need the running GUI
reims-studio --cli host raw-disks                  # raw devices available for passthrough
reims-studio --cli data migrate <DST> --check      # copy/plan a portable-folder move
reims-studio --cli key-down shift                  # held keys/buttons (TTL-released)
reims-studio --cli button-down left 100 200
reims-studio --cli release
reims-studio --cli snapshot list
reims-studio --cli shot ~/screen.png
reims-studio --cli diagnostics export    # redacted zip into reports/
reims-studio --check                     # verify engine + rendered QEMU command, no display
reims-studio --mcp                       # MCP server over stdio (27 tools, see docs/MCP.md)
```

Per-VM commands take `--vm=<name>`; held input (`key-down`/`key-up`, `button-down`/`button-up`, `release`) mirrors the MCP held-key ledger with a 120 s TTL.

## Requirements

The launcher's sizing presets are **recommendations**, not hard limits—you can tune VM resources freely down to the minimum:

- **OS:** Windows 10/11 (x64) or Linux x86-64 (`glibc 2.35+` / Ubuntu 22.04+)
- **Linux GUI library:** `libxkbcommon-x11` is needed for the window to open (`libxkbcommon-x11-0` on Debian/Ubuntu); Doctor names the package when it is missing
- **CPU:** Hardware virtualization enabled in BIOS (`WHPX` on Windows, `KVM` on Linux)
- **RAM:** **2 GB minimum** (8–16 GB recommended for smoother macOS multitasking)
- **Storage:** 60+ GB of free disk space recommended for the VM disk and Apple installer
- **GPU (for the guest):** Vulkan 1.3-capable GPU (discrete or integrated) for hardware acceleration; otherwise falls back to `VMware SVGA`. The launcher's own UI is software-rendered and needs no GPU.
- **Bridge mode only:** Windows needs a capture driver — the bundled **TAP-Windows** adapter (installed silently by the Doctor fix, one UAC prompt) for the direct-TAP path, or **Npcap ≥ 1.83** when bridging a physical adapter through the capture hub; Linux needs `iproute2` (the `ip` command) and `/dev/net/tun`, and a bridge-mode cold start raises a `pkexec` prompt to prepare the TAP device (see [docs/BRIDGE.md](docs/BRIDGE.md)). NAT and network-off modes need neither. Wi-Fi uplinks are refused — bridge mode is wired-only.
- **Raw disk passthrough on Linux:** the account needs access to disk devices (the Doctor `raw-disks` fix adds it to the `disk` group via a udev rule; log in again afterwards).

*Verified hosts: **Windows 10** on an **Intel Pentium Gold 7505** (using its **integrated UHD graphics**, 2 GB RAM minimum tested) and **Windows 11** on an **AMD Ryzen 7 5800X**.*

**ARM64 (beta):** ARM64 launcher builds are published as beta assets: [`reims-studio-windows-arm64-beta.exe`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-arm64-beta.exe) and [`reims-studio-linux-arm64-beta.tar.gz`](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-arm64-beta.tar.gz). Beta means untested on real hardware, not a stripped-down build: Linux ARM is the usable beta platform end to end — install the ARM engine from the separate `engines-arm-<channel>` engine channel and create/start an arm64 macOS VM through `reims-ctl` (KVM on ARM Linux). Windows ARM64 has the launcher but no engine: upstream `reims-vgpu` has no Windows ARM64 support, so its catalog stays empty. The embedded macOS guest helpers are x86_64 builds and do not run inside an arm64 guest. See [docs/ENGINE.md](docs/ENGINE.md#arm-channel-beta).

## FAQ

**Does it touch my system?**
No. Reims Studio runs from a portable folder with no installation, background services, or registry changes. Administrator privileges are requested only for optional host fixes you explicitly approve — and, on Linux, for the `pkexec` prompt when a bridge-mode VM cold-starts and its TAP device/bridge plan is not yet in place (dismissing it refuses that start and prints the manual commands).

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
