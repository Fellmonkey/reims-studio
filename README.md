<p align="center">
  <img src="crates/app/assets/reims-banner.svg" alt="Reims Studio" width="100%">
</p>

<h1 align="center"><img width="32" height="32" align="absmiddle" alt="Reims Studio logo" src="https://github.com/user-attachments/assets/e91d7958-9525-4c4a-8185-01efdebfce9c" /> Reims Studio</h1>

<p align="center">
  <strong>GPU-accelerated macOS virtual machines on Windows and Linux.</strong>
  <br>
  Portable. Prebuilt. Native. No compilation required.
</p>

<p align="center">
  <a href="https://github.com/Fellmonkey/reims-studio/releases/latest"><img src="https://img.shields.io/github/v/release/Fellmonkey/reims-studio?style=flat-square&label=release&color=6366f1" alt="Latest release"></a>
  <a href="https://github.com/Fellmonkey/reims-studio/releases"><img src="https://img.shields.io/github/downloads/Fellmonkey/reims-studio/total?style=flat-square&color=0ea5e9" alt="Total downloads"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows 10 and 11">
  <img src="https://img.shields.io/badge/Linux-x86__64-FCC624?style=flat-square&logo=linux&logoColor=black" alt="Linux x86-64">
  <img src="https://img.shields.io/badge/Rust-Native-CE422B?style=flat-square&logo=rust&logoColor=white" alt="Built with Rust">
  <a href="https://github.com/steelbrain/reims-vgpu"><img src="https://img.shields.io/badge/vGPU-reims--vgpu-8B5CF6?style=flat-square" alt="Powered by reims-vgpu"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-22C55E?style=flat-square" alt="Apache 2.0 license"></a>
</p>

<p align="center">
  <a href="#download">Download</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#features">Features</a> ·
  <a href="#how-it-works">Architecture</a> ·
  <a href="#automation">CLI &amp; MCP</a> ·
  <a href="docs/README.md">Documentation</a>
</p>

<br>

<p align="center">
  <a href="https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-x64.exe"><img src="https://img.shields.io/badge/Download_for_Windows-x64-2563EB?style=for-the-badge&logo=windows&logoColor=white" alt="Download for Windows x64"></a>
  <a href="https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.tar.gz"><img src="https://img.shields.io/badge/Download_for_Linux-x64-334155?style=for-the-badge&logo=linux&logoColor=white" alt="Download for Linux x64"></a>
</p>

<p align="center">
  No installer. No Electron. No browser runtime.
</p>

---

**Reims Studio** is a portable, open-source virtual machine manager for running
macOS Tahoe on Windows and Linux.

It combines [QEMU](https://www.qemu.org/),
[reims-vgpu](https://github.com/steelbrain/reims-vgpu) and
[metal2vulkan](https://github.com/steelbrain/metal2vulkan) with a native Rust
interface, guided installation, prebuilt engines and integrated guest tools.

Instead of configuring QEMU manually, compiling dependencies or maintaining
launch scripts, you manage virtual machines from a single portable application.

On supported hardware, macOS Metal graphics are translated to Vulkan and
executed on your physical GPU. The launcher itself renders entirely on the CPU.

<p align="center">
  <img
    src="docs/assets/Reims Studio dashboard.png"
    alt="Reims Studio dashboard in dark and light themes"
    width="100%">
</p>

<p align="center">
  <sub>One native interface for installation, virtual machines, hardware, networking and diagnostics.</sub>
</p>

## At a glance

<p align="center">
  <img
    src="docs/assets/reims-footprint.svg"
    alt="Reims Studio launcher: approximately 17 MB native binary, 33 MB idle working set (64 MB with a VM running), CPU-rendered interface and no browser runtime."
    width="100%">
</p>

| | |
|---|---|
| **Graphics** | Metal → Vulkan hardware acceleration with an SVGA fallback |
| **Installation** | Guided setup, automatic host checks and prebuilt engines |
| **Portability** | Move your VM data between compatible Windows and Linux hosts |
| **VM management** | Snapshots, suspend, resume, cloning and disk management |
| **App windows** | Native macOS app windows through the Stream profile, with an Apps page, app installs from `.dmg`/`.pkg`/`.app`, host shortcuts/file associations and `--launch-app`/`--install-app` (preview: Windows live checks cover app registry sync, `.app` install, open and uninstall; Linux Wayland/X11, real `.dmg`/`.pkg` installs and host shortcuts still need live verification) |
| **Guest integration** | Clipboard, shared folders, file transfers and input |
| **Networking** | NAT, wired bridge and network-off modes |
| **Automation** | Native CLI, JSON output and an MCP server with 27 tools |
| **Interface** | Light and dark themes, seven languages and RTL support |

## See it in action

<p align="center">
  <a href="https://youtu.be/kT5OvJIgq9Y">
    <img
      src="https://img.youtube.com/vi/kT5OvJIgq9Y/maxresdefault.jpg"
      alt="Watch the complete Reims Studio setup on YouTube"
      width="800">
  </a>
</p>

<p align="center">
  <strong><a href="https://youtu.be/kT5OvJIgq9Y">▶ Watch the uncut 6-minute setup</a></strong>
  <br>
  <sub>From downloading the launcher to a running macOS Tahoe VM. No cuts.</sub>
</p>

---

## Download

Download the latest portable build for your platform.

| Platform | Download | Package size |
|---|---|---:|
| Windows 10 / 11 · x64 | [**reims-studio-windows-x64.exe**](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-x64.exe) | ~17 MB |
| Linux · x86-64 (AppImage) | [**reims-studio-linux-x64.AppImage**](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.AppImage) | ~11 MB |
| Linux · x86-64 (tar.gz) | [**reims-studio-linux-x64.tar.gz**](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-x64.tar.gz) | ~10 MB |

[All releases](https://github.com/Fellmonkey/reims-studio/releases) ·
[Changelog](CHANGELOG.md) ·
[ARM64 beta](#arm64-beta) ·
[NixOS / Nix flake](#nixos--nix-flake)

> **Note:** These downloads contain the launcher, not a macOS installation.
> Engine bundles and the macOS installer are downloaded separately during setup.

> **Important:** Reims Studio does not distribute macOS or Apple installation
> files. macOS installers are downloaded directly from Apple. Apple's macOS
> software license restricts virtualization to Apple-branded hardware. Make
> sure your use complies with the applicable license terms.

## Quick Start

<p align="center">
  <img
    src="docs/assets/reims-workflow.svg"
    alt="Setup workflow: launch Reims Studio, check the host with Doctor, install a verified engine, download macOS from Apple, configure and boot the virtual machine."
    width="100%">
</p>

### 1. Launch Reims Studio

**Windows**

Download the executable, place it in a writable folder and run it.

No installation is required.

**Linux**

Download the AppImage and run it:

```bash
chmod +x reims-studio-linux-x64.AppImage
./reims-studio-linux-x64.AppImage
```

The AppImage bundles `libxkbcommon-x11` and the clipboard helper, and keeps
its portable data in `$XDG_DATA_HOME/reims-studio` (default
`~/.local/share/reims-studio`). Set `REIMS_PORTABLE_DIR` to keep it elsewhere.

Or extract the tar.gz archive and run the launcher inside it:

```bash
tar -xzf reims-studio-linux-x64.tar.gz
chmod +x reims-studio-linux-x64 reims-clip-tool
./reims-studio-linux-x64
```

On Debian or Ubuntu, the tar.gz bundle needs one system library if it is
missing (the AppImage already carries it):

```bash
sudo apt install libxkbcommon-x11-0
```

NixOS users can install the launcher through the [Nix flake](#nixos--nix-flake).

### NixOS / Nix flake

The repository is a flake. Run the launcher directly:

```bash
nix run github:Fellmonkey/reims-studio
```

Or add it as a flake input and enable the NixOS module:

```nix
# flake.nix
inputs.reims-studio.url = "github:Fellmonkey/reims-studio";
```

```nix
# configuration.nix
{ inputs, ... }:
{
  imports = [ inputs.reims-studio.nixosModules.default ];
  programs.reims-studio.enable = true;
}
```

Without the module, add
`inputs.reims-studio.packages.${pkgs.stdenv.hostPlatform.system}.default` to
`environment.systemPackages`, or apply `inputs.reims-studio.overlays.default`
and install `pkgs.reims-studio`.

The flake builds the launcher from source for x86-64 and ARM64 Linux and wraps
it in an FHS environment: the downloaded prebuilt engine bundles (QEMU,
`qemu-img`, `reims-ctl`) are built for an FHS distribution, so the FHS root
supplies every library they link or dlopen along with the launcher's
X11/Wayland stack (including `libxkbcommon-x11`) and the Vulkan loader, while
host GPU drivers and Vulkan ICDs come from `/run/opengl-driver`. The wrapper
keeps portable data in `$XDG_DATA_HOME/reims-studio` (default
`~/.local/share/reims-studio`, override with `REIMS_PORTABLE_DIR`), ships
`reims-clip-tool` beside the launcher for clipboard sync, marks the build
as managed by Nix so the in-app updater tells you to update through Nix instead
of overwriting the store, and points launch-at-login entries back at the
wrapper so the engine still runs inside the FHS environment after login.

The FHS wrapper runs the launcher inside an unprivileged bubblewrap user
namespace, so setuid helpers such as `pkexec` and `sudo` do not work inside
it: Doctor's in-app **Apply** buttons and automatic bridge-mode TAP setup
cannot change the host. Apply the supported privileged prerequisites through
`programs.reims-studio.hostTuning`, `users.users.<name>.extraGroups`, or the
manual commands Doctor prints; NAT and off networking work without elevation.

The NixOS module also configures the Linux host prerequisites Doctor checks
through `programs.reims-studio.hostTuning` (all enabled by default, each fix
individually toggleable):

- `vulkan` — adds `vulkan-loader` to `hardware.graphics.extraPackages` and
  enables `hardware.graphics`.
- `kvmIgnoreMsrs` — persists `options kvm ignore_msrs=Y` in modprobe config.
- `maxMapCount` - sets `vm.max_map_count` to 4194304. Doctor only warns about a
  low value on NVIDIA hosts, but raising it is safe on any Vulkan GPU.
- `udevRules` — installs the USB passthrough and raw-disk rules at
  `/etc/udev/rules.d/70-reims-ctl-usb.rules` and `71-reims-ctl-disk.rules`,
  where Doctor looks for them.

The USB passthrough rule intentionally excludes hubs; Doctor's USB usability
probe skips hub nodes (`bDeviceClass` 09) to match it. The rules grant access to
the active session and the `kvm`/`disk` groups; add your user to those groups
(`users.users.<name>.extraGroups = [ "kvm" "disk" ];`) for `/dev/kvm` and
non-session raw-disk access.

Reboot after the first rebuild so the `kvm` module parameter takes effect. Set
`programs.reims-studio.hostTuning.enable = false` (or toggle individual
options) to manage them yourself; `vm.max_map_count` is only a default, so an
explicit `boot.kernel.sysctl."vm.max_map_count"` value wins.

The prebuilt macOS guest helpers (clipboard agent, window-geometry helper and
overlay panel) are embedded by default from the committed baseline in
`crates/app/assets-prebuilt/`, so the Nix package ships the same guest tools
as the official release bundles. Official releases refresh those binaries from
the macOS build jobs before compiling the launcher. To substitute a replacement
set (`guest-agent`, `wingeom`, `overlayd`), override `guestAssets`:

```nix
programs.reims-studio.package =
  inputs.reims-studio.packages.${pkgs.stdenv.hostPlatform.system}.reims-studio.override {
    guestAssets = ./guest-assets;
  };
```

### 2. Check your host

The built-in **Doctor** checks virtualization, memory, GPU and Vulkan
support, system libraries and optional networking before you create a VM,
and offers guided one-click fixes for the findings it can repair.

See [Built-in Doctor](#built-in-doctor) for the full check list.

### 3. Install an engine

Choose a compatible prebuilt engine bundle.

Reims Studio downloads it, verifies its SHA-256 checksum and prepares
the required runtime files automatically. Interrupted downloads can resume.

### 4. Configure macOS

Select a macOS version and download its installer directly from Apple.

The setup wizard recommends CPU, memory and disk settings based on your
host hardware. You can adjust them before creating the VM. **Storage folder**
on the same step lets each VM keep its large files (system disk, installer
image and installer downloads) on another drive; leave it empty to keep them
in the portable data folder. Existing installer images are picked on the
installer-source row. Existing VMs can be relocated later from **Machines →
More actions → Move storage…** (or **Change storage folder…** in the active
VM's settings card); the move copies the disk and installer with progress,
verifies them, updates the VM contract and removes the old copies.

### 5. Boot your VM

Reims Studio prepares OpenCore, firmware and virtual disks, then guides you
through macOS Recovery and installation.

Once macOS is running, enable Guest Tools for clipboard synchronization,
shared folders and desktop integration.

> **Tip:** You do not need a dedicated graphics card. A compatible integrated
> GPU with Vulkan 1.3 support can also provide guest graphics acceleration.

---

## How it works

Reims Studio separates the launcher, virtualization engine and guest
integration into independent layers.

<p align="center">
  <img
    src="docs/assets/reims-architecture.svg"
    alt="Architecture: Reims Studio controls QEMU through reims-ctl. Guest CPUs use WHPX or KVM. Metal graphics pass through reims-vgpu and metal2vulkan to the host Vulkan GPU. The guest agent connects to the host bridge for desktop integration."
    width="100%">
</p>

### Native launcher

The interface is built with **Rust**, **iced** and **vello-cpu** - no
embedded Chromium, Electron or WebView.

### Hardware virtualization

QEMU runs the virtual machine on the host's virtualization backend - the
Windows Hypervisor Platform (WHPX) on Windows, Kernel-based Virtual Machine
(KVM) on Linux - and Reims Studio manages the engine configuration and VM
lifecycle through `reims-ctl`.

### GPU acceleration

On supported systems, macOS Metal graphics pass through `reims-vgpu` and
`metal2vulkan` to the host Vulkan driver and your physical GPU - graphics
translation rather than exclusive ownership of a graphics card.

If acceleration is unavailable, the VM can use VMware SVGA fallback mode.

[Explore the architecture →](docs/ARCHITECTURE.md)

---

## Features

### Virtual machine management

Manage your virtual machines from the **Machines** page.

| Feature | Description |
|---|---|
| Create & import | Create a new VM or import an existing disk image |
| Snapshots | Save and restore qcow2 disk snapshots |
| Cloning | Create copy-on-write clones without immediately duplicating the entire disk |
| Suspend & resume | Save a running VM's state and continue later on compatible hardware |
| Disk management | Resize and compact virtual disks |
| Device passthrough | Connect supported USB devices and raw host disks |
| Resource controls | Configure CPU, memory, disk controllers and caching |
| Live dashboard | Monitor VM status and resource usage |
| Session recovery | Reconnect to an existing VM after restarting the launcher |

### Graphics & display

- Metal-to-Vulkan GPU acceleration
- Integrated and discrete GPU support
- Explicit GPU selection on multi-GPU hosts
- VMware SVGA fallback and graphics Safe Mode
- Software Vulkan diagnostics with `lavapipe`
- Automatic resolution adjustment
- Aspect ratio locking
- Borderless and fullscreen modes
- App windows (preview): each macOS application window as a native host window, or the desktop as Mac mode, driven from the CLI, the Apps page and `--launch-app`/`--install-app`. Windows uses Win32 surfaces; Linux uses Wayland or X11 backends selected from the session environment (Linux live verification pending). The Apps page shows Stream status, view controls, gate cards and the app library with icons, install/uninstall dialogs and progress; Settings holds the App windows (including the package-helper toggle), Power and Shortcuts and file types cards; host shortcuts and file associations are manifest-owned and pending live verification on real desktops
- Custom keyboard mappings and modifier remapping
- Optional Windows IME integration

### Guest integration

macOS does not have to feel disconnected from your host desktop.

<p align="center">
  <img
    src="docs/assets/reims-integration.svg"
    alt="Desktop integration between Windows or Linux and macOS: clipboard sync, file transfers, WebDAV shared folders, keyboard and mouse input, and guest services through an authenticated bridge."
    width="100%">
</p>

| Integration | Behavior |
|---|---|
| Clipboard | Synchronize text between host and guest |
| File clipboard | Copy files while preserving their names |
| Image clipboard | Transfer PNG images between desktops |
| Shared folders | Access host files through `~/ReimsShare` |
| Additional shares | Mount extra folders through WebDAV |
| Drag & drop | Drag files onto supported VM windows and out of the guest to the host |
| Transfer journal | View file transfer activity inside macOS |
| Guest input | Send text, keyboard and mouse events |
| Mount supervision | Automatically supervise the guest share mount |

Clipboard access is configurable per VM.

Text synchronization is enabled by default. File and image synchronization
are opt-in.

The embedded Rust guest agent handles macOS pasteboard integration, transfer
notifications, shared-folder mounting and input delivery.

### Networking

Choose a network mode independently for each virtual machine.

| Mode | External network | LAN presence | Extra bridge setup |
|---|---|---|---|
| **NAT** | Through the host | Via port forwarding | No |
| **Bridge** | Direct LAN access | Separate network identity | Yes |
| **Off** | Disabled | None | No |

A separate management link supports guest integration in bridge and
network-off modes.

Additional networking features:

- SSH, SMB and Screen Sharing port-forwarding presets
- Custom port-forwarding rules
- System DNS or DNS-over-HTTPS
- Configurable guest DNS proxy
- Windows TAP-Windows and Npcap support
- Linux kernel TAP support

> **Note:** Bridge mode requires a wired Ethernet uplink. Wi-Fi bridging is
> not supported. NAT does not require bridge drivers.

[Networking and bridge configuration →](docs/BRIDGE.md)

### Guided installation

Reims Studio manages the components normally required to prepare a
macOS virtual machine.

- Version selection by name or version number
- OpenCore and OVMF preparation
- Installer image creation
- Recovery installation checklist
- Optional unattended Recovery installation
- Pause, resume and installation status monitoring
- Offline first-boot account provisioning

### Built-in Doctor

Instead of leaving you to interpret a failed QEMU startup, Reims Studio
checks the host and reports actionable findings.

| Check | Examples |
|---|---|
| Virtualization | WHPX, Hyper-V, KVM and CPU virtualization |
| Graphics | GPU detection, Vulkan support and driver availability |
| Memory | Available RAM and host memory configuration |
| Storage | Free space, permissions and disk access |
| Linux | Missing packages, KVM permissions and kernel settings |
| Network | TAP devices, capture drivers and bridge configuration |

Doctor runs in the background at launch. Its latest report is available
in Settings.

Supported host changes require explicit approval. Each fix is applied through
the host-mutation layer, recorded in `host-mutations.json`, and can be removed
later from Settings or `reims-studio --cli host integration cleanup --yes`.

### Portable by design

Reims Studio keeps its application data in a portable directory structure.

```text
Reims Studio/
├── reims-studio             Native launcher
├── engines/                 Installed engine bundles
├── reims-ctl/               VM management runtime
├── vms/                     Virtual machines
├── cache/                   Downloaded resources
├── host-mutations.json      Owner-only host-change manifest and journal
└── reports/                 Exported diagnostics
```

Move your portable data to another drive or a compatible host.

Generated paths can be repaired automatically during startup. For a
controlled migration, use `data migrate` to copy the data directory and
rewrite generated paths.

Use the matching launcher and engine for the destination platform.
Suspended VM state may not be portable across different hardware.

- Portable data migration
- Automatic path repair
- System tray controls where supported

Persistent changes outside the portable folder are recorded in the
`host-mutations.json` manifest and capped journal (owner-only on Unix). **Settings → Host
integration** or `reims-studio --cli host integration cleanup --yes` inspects
and removes only entries the launcher created; probes report pre-existing targets
as `present` and host-modified files as `stale`, and neither is adopted or
deleted. Stop running VMs before cleanup.

The exceptions to the portable-folder promise are:

- the optional launch-at-login entry (`ReimsStudio.lnk` on Windows,
  `reims-studio.desktop` on Linux), managed by its Settings toggle and
  removable by cleanup;
- explicit Doctor host fixes and Linux bridge-mode TAP/bridge preparation,
  elevated at apply time and recorded in the manifest once they create host
  state;
- launcher self-update, which replaces the executable in place (and extracts
  shipped extras beside it on Linux); it is the app binary itself and is not
  recorded as a host mutation;
- user-chosen outputs and destinations (diagnostics export, screenshots,
  custom storage folder, data migration destination) and transient runtime
  sockets or temporary files;
- on NixOS, host prerequisites configured declaratively by the Nix module
  instead of the launcher;
- the reboot/restart command, a one-shot elevated action rather than a
  persistent change.

### Engine management & updates

Engine bundles are distributed through GitHub Releases on `master`,
`development` and `patched` channels, plus an experimental ARM64 channel.
Reims Studio supports resumable downloads, SHA-256 verification,
manifest-based compatibility checks and engine capability detection.

Engine updates are applied after the VM stops.

Launcher updates also support checksum verification, channel selection and
an update kill-switch.

[Engine bundles and compatibility →](docs/ENGINE.md)

---

## Lightweight by design

The launcher is deliberately independent of the guest graphics pipeline:
its interface is rendered on the CPU, which leaves GPU resources for the
guest and other host applications.

At ~17 MB the native binary uses ~33 MB working set when idle with no VM,
~64 MB with a VM running and ~44 MB on the setup wizard.

These measurements describe the launcher itself, not QEMU, the running
macOS guest, engine bundles or downloaded installation media. Actual
memory usage varies with the platform and workload.

---

## System requirements

### Supported platforms

| Platform | Launcher | VM engine | Virtualization |
|---|:---:|:---:|---|
| Windows 10 x64 | ✅ | ✅ | WHPX |
| Windows 11 x64 | ✅ | ✅ | WHPX |
| Linux x86-64 | ✅ | ✅ | KVM |
| Linux ARM64 | 🧪 Beta | 🧪 Beta | KVM |
| Windows ARM64 | 🧪 Beta | ❌ | — |

### Hardware

| Component | Minimum / required | Recommended |
|---|---|---|
| CPU | Hardware virtualization enabled | Modern multi-core processor |
| VM memory | 2 GB | 8–16 GB for multitasking |
| Storage | Depends on the selected VM configuration | 60+ GB free |
| Guest graphics | SVGA fallback | Vulkan 1.3-capable GPU |
| Host display | CPU-rendered launcher | No dedicated GPU required |

The sizing presets are recommendations, not fixed limits.

The host also needs enough memory for its operating system and other
running applications.

### Platform dependencies

<details>
<summary><strong>Windows</strong></summary>

- Windows 10 or Windows 11, x64
- Hardware virtualization enabled in BIOS/UEFI
- Windows Hypervisor Platform (WHPX)
- Vulkan 1.3 graphics driver for guest GPU acceleration

Optional wired bridge networking requires one of:

- TAP-Windows for the direct TAP path
- Npcap 1.83 or newer for physical adapter capture

Doctor can install the bundled TAP-Windows adapter after administrator
approval.

</details>

<details>
<summary><strong>Linux</strong></summary>

- x86-64 Linux with glibc 2.35 or newer
- Ubuntu 22.04 or a compatible distribution
- KVM access
- `libxkbcommon-x11` (Debian/Ubuntu: `libxkbcommon-x11-0`) for the tar.gz
  bundle; the AppImage bundles it and the Nix flake's FHS package provides it
- A Wayland (`WAYLAND_DISPLAY`) or X11/XWayland (`DISPLAY`) desktop session for
  the App windows preview: the Wayland and X11 presentation libraries are part
  of the launcher build, so no extra packages are needed beyond a working
  desktop session
- Vulkan 1.3 graphics driver for guest GPU acceleration

Optional wired bridge networking requires:

- `iproute2`
- `/dev/net/tun`
- Permission to prepare a TAP device and bridge

A bridge-mode cold start may request authorization through `pkexec`.

Raw disk passthrough requires access to the corresponding disk devices.

> **Warning:** Membership in the Linux `disk` group can grant broad access to
> physical storage. Enable raw disk access only when necessary.

</details>

<details>
<summary><strong>Tested hardware</strong></summary>

| Host | Processor | Graphics |
|---|---|---|
| Windows 10 | Intel Pentium Gold 7505 | Integrated Intel UHD Graphics |
| Windows 11 | AMD Ryzen 7 5800X | — |

The minimum 2 GB memory configuration was tested on the Intel system.

This is a list of tested configurations, not an exhaustive compatibility
list or performance guarantee.

</details>

### ARM64 beta

Experimental launcher builds are available:

| Platform | Download |
|---|---|
| Windows ARM64 | [reims-studio-windows-arm64-beta.exe](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-windows-arm64-beta.exe) |
| Linux ARM64 | [reims-studio-linux-arm64-beta.AppImage](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-arm64-beta.AppImage) |
| Linux ARM64 | [reims-studio-linux-arm64-beta.tar.gz](https://github.com/Fellmonkey/reims-studio/releases/latest/download/reims-studio-linux-arm64-beta.tar.gz) |

**Linux ARM64:** ARM engine bundles are available through a separate
`engines-arm-<channel>` catalog. ARM64 macOS VMs can be created and
started through `reims-ctl` with KVM.

**Windows ARM64:** The launcher is available, but no compatible VM engine
is currently provided by upstream `reims-vgpu`.

The embedded macOS guest helpers are currently x86-64 builds and do not
run inside an ARM64 guest.

ARM64 builds are experimental and have not been validated on real hardware.

[Read the ARM64 engine documentation →](docs/ENGINE.md#arm-channel-beta)

---

## Automation

Reims Studio is not limited to its graphical interface.

The same executable provides a command-line interface, structured JSON
output and a Model Context Protocol server.

### Command-line interface

```bash
reims-studio --cli doctor
reims-studio --cli vm status --json
reims-studio --cli vm start
```

When the GUI is running, commands are forwarded to the existing instance.
Otherwise, supported commands execute directly in the CLI process.

#### Create a virtual machine

```bash
reims-studio --cli vm create my-vm --cpus 4 --memory 8G --start
reims-studio --cli vm create my-vm --cpus 4 --memory 8G --storage-dir /fast/reims-vms
```

#### Manage an existing VM

```bash
reims-studio --cli vm status --vm=my-vm --json
reims-studio --cli vm set --vm=my-vm --cpus 8
reims-studio --cli snapshot list
```

#### Capture diagnostics

```bash
reims-studio --cli diagnostics export
```

#### Inspect and clean up host changes

```bash
reims-studio --cli host integration list --json
reims-studio --cli host integration status --json
reims-studio --cli host integration cleanup --yes
```

`list` and `status` report recorded host mutations and their statuses.
`cleanup` without `--yes` prints the removal plan and exits without changing
the host; with `--yes` it removes only manifest-owned entries and reports
removed, already-absent, skipped, failed and remaining counts. As everywhere,
`--portable <dir>` selects the portable folder.

#### App windows (Stream mode, preview)

```bash
reims-studio --cli stream start app_windows --vm=my-vm
reims-studio --cli stream status --json --vm=my-vm
reims-studio --cli stream view mac_mode --vm=my-vm
reims-studio --cli stream pause --vm=my-vm
reims-studio --cli stream resume --vm=my-vm
reims-studio --launch-app com.apple.Safari --vm=my-vm
reims-studio --install-app "D:\Downloads\Tools.dmg" --vm=my-vm
reims-studio --tray --portable "D:\ReimsStudio"

reims-studio --cli app list --json --vm=my-vm
reims-studio --cli app sync --vm=my-vm
reims-studio --cli app install ./TestApp.app --vm=my-vm
reims-studio --cli app open com.apple.ActivityMonitor --vm=my-vm
reims-studio --cli app remove com.reims.testapp --yes --vm=my-vm
```

Requires a running Reims Studio instance for the stream control commands,
`--launch-app`, `--install-app` and the GUI-backed `app` commands (served over
the single-instance pipe; with no instance running, `--launch-app` and
`--install-app` start one hidden in the tray, while `app list` always works
from the on-disk registry), an engine with the `window-stream` capability and
a signed-in macOS user (no auto-login yet). `.pkg` installs need the opt-in
package helper in **Settings → App windows**; `.dmg` and `.app` installs do not.
App windows and Mac mode switch without restarting the VM; `vm stop` ends the
session. The Apps page carries the view control, Stream status and the live app
library (icons, install/uninstall dialogs, progress banners), and Settings
holds the App windows, Power and Shortcuts and file types cards; the host app
registry, icon cache, guest job channels and host shortcuts/file associations
are documented in [App windows and Stream mode](docs/APP-MODE.md) and
[Networking](docs/BRIDGE.md). Windows uses Win32 surfaces; Linux selects the
Wayland backend when `WAYLAND_DISPLAY` is set or the X11 backend when only
`DISPLAY` is set, with live verification on Linux desktops still pending. Live
checks on Windows covered app sync/list, `.app` install, open and uninstall;
real `.dmg`/`.pkg` installs and host shortcut/association behavior still need
live verification. See [App windows and Stream mode](docs/APP-MODE.md).

<details>
<summary><strong>More CLI examples</strong></summary>

**Virtual machines**

```bash
reims-studio --cli vm import my-vm --disk ~/old.qcow2 --storage-dir /fast/reims-vms
reims-studio --cli vm clone
reims-studio --cli vm autoinstall status
reims-studio --cli host raw-disks
```

**Guest interaction**

```bash
reims-studio --cli shot ~/screen.png
reims-studio --cli key-down shift
reims-studio --cli button-down left 100 200
reims-studio --cli release
```

Held keys and mouse buttons are automatically released after a
120-second timeout.

**Offline first-boot provisioning**

```bash
reims-studio --cli vm provision \
  --full-name "Ada Lovelace" \
  --account ada \
  --password-stdin \
  --agree-sla
```

**Portable data migration**

```bash
reims-studio --cli data migrate /path/to/destination --check
```

**Headless configuration validation**

```bash
reims-studio --check
```

Validates the engine and generated QEMU command without opening a display.

**Global options**

| Option | Description |
|---|---|
| `--cli` | Run a CLI command |
| `--json` | Request structured JSON output |
| `--vm=<name>` | Select a virtual machine |
| `--portable=<folder>` | Select a portable data directory |
| `--check` | Validate engine and QEMU configuration |
| `--mcp` | Start the MCP server over stdio |

</details>

> **Note:** `vm autoinstall start` and `vm autoinstall resume` require an open
> GUI instance because the installation worker runs inside that process.
> `status`, `stop`, `pause` and `preflight` can run without it.

### MCP server

Connect compatible AI agent clients to a macOS virtual machine using the
built-in **Model Context Protocol** server.

```bash
reims-studio --mcp
```

The server exposes **27 tools** over stdio.

| Category | Capabilities |
|---|---|
| VM lifecycle | Inspect and control virtual machines |
| Observation | Capture guest screenshots |
| Input | Send keyboard, mouse and text input |
| Snapshots | Manage virtual machine snapshots |
| Sessions | Create isolated session clones |
| Advanced control | Access QEMU machine commands |

This makes Reims Studio suitable for automated UI testing, reproducible
desktop workflows and agent-controlled development environments.

> **Warning:** MCP tools can control virtual machines and interact with their
> contents. Only connect trusted clients. Use disposable VM clones when
> working with untrusted workloads.

[MCP configuration and tool reference →](docs/MCP.md)

---

## Diagnostics & troubleshooting

Reims Studio includes built-in diagnostics for both the launcher and
virtualization engine.

- Live log viewer with filtering
- Host compatibility reports
- Known crash signature detection
- QMP debugging panel
- Graphics Safe Mode
- Redacted diagnostic archive export

For common problems and their fixes, see
[TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

To generate a diagnostic report:

```bash
reims-studio --cli diagnostics export
```

The exported ZIP is saved under `reports/` and contains a diagnostic
summary, Doctor findings, configuration details, crash signatures and
recent log excerpts.

Review the archive before sharing it publicly.

[Open an issue](https://github.com/Fellmonkey/reims-studio/issues) ·
[Browse documentation](docs/README.md)

---

## Security & privacy

Reims Studio is designed to keep host integration explicit and configurable.

| Area | Behavior |
|---|---|
| Application | Portable executable without a mandatory installer |
| Engine downloads | SHA-256 checksum verification |
| Launcher updates | Verified downloads with configurable update behavior |
| macOS installer | Downloaded directly from Apple |
| Guest bridge | Token-authenticated communication |
| Clipboard | Per-VM policies with opt-in files and images |
| Networking | Configurable independently for each VM |
| Privileged changes | Explicit approval for supported host fixes, recorded in a manifest (owner-only on Unix) and reversible from cleanup |
| Diagnostics | Redacted diagnostic export |

Optional components such as virtualization features, network drivers,
TAP devices and raw disk permissions may require system changes. Persistent
host changes are recorded in `host-mutations.json`; **Settings → Host
integration** and `reims-studio --cli host integration cleanup --yes` remove
only entries the launcher created.

A virtual machine is not a complete security boundary. Shared folders,
clipboard synchronization, device passthrough and management interfaces
should be enabled according to your trust model.

Found a security issue? Please follow the [Security Policy](SECURITY.md).

---

## FAQ

<details>
<summary><strong>Do I need to compile anything?</strong></summary>

No. Reims Studio downloads prebuilt engine bundles and prepares the
required runtime files automatically.

</details>

<details>
<summary><strong>Do I need a dedicated GPU?</strong></summary>

No. Compatible integrated graphics can also provide GPU acceleration.

The guest requires Vulkan 1.3 support for the accelerated graphics path.
Unsupported hardware can use VMware SVGA fallback mode.

</details>

<details>
<summary><strong>Is this GPU passthrough?</strong></summary>

No. Reims Studio uses a virtual GPU and Metal-to-Vulkan translation.

The host GPU remains available to the host operating system and other
applications. An exclusively assigned physical GPU is not required.

</details>

<details>
<summary><strong>Does Reims Studio include macOS?</strong></summary>

No. Reims Studio does not bundle macOS installation media.

The installer is downloaded directly from Apple's servers during setup.

</details>

<details>
<summary><strong>Does it modify my system?</strong></summary>

The launcher itself is portable and does not require installation,
registry changes or a mandatory background service.

Optional host fixes can modify system settings, install drivers or update
permissions after approval. Persistent changes the launcher makes are recorded
in the portable folder's `host-mutations.json` manifest (owner-only on Unix)
and can be removed with **Settings → Host integration** or
`reims-studio --cli host integration cleanup --yes`.

Linux bridge-mode startup can also request authorization to prepare
network devices. Self-updates replace the launcher executable in place, and on
NixOS the Nix module configures host prerequisites. See
[Portable by design](#portable-by-design) for every exception.

</details>

<details>
<summary><strong>Can I run it from an external SSD?</strong></summary>

Yes. Reims Studio supports portable data directories.

A fast external SSD is recommended for virtual machine disks. Choose a
per-VM **Storage folder** on the Configure step or pass `--storage-dir` to
`vm create`/`vm import`; the VM's contract stays in the portable folder while
its disk, installer image and installer downloads live under the chosen
folder. Existing VMs can be moved between folders from **Machines → Move
storage…**; configuration, firmware, OpenCore and tokens stay in the portable
folder while disk and installer follow the chosen folder. The portable folder
itself still holds engines, caches, settings and any default-storage VMs, and
can be moved under **Settings → Data folder location**. Make sure the
destination filesystem supports the required file sizes and permissions.

</details>

<details>
<summary><strong>Can I move a VM between Windows and Linux?</strong></summary>

Portable VM data can be moved between compatible hosts.

Use the appropriate launcher and engine for the destination platform.
Automatic path repair and the data migration command help update generated
paths.

Shut down the VM before moving it. Suspended state can depend on the
original hardware configuration.

</details>

<details>
<summary><strong>Can I use Reims Studio without the GUI?</strong></summary>

Most operations are available through the native CLI.

The unattended installation worker currently requires a running GUI
instance to start or resume. Other supported operations can execute
headlessly.

</details>

<details>
<summary><strong>What is App windows mode?</strong></summary>

App windows is the Stream display profile: a headless VM whose screen is read
over VNC and presented as native host windows, one per macOS application (and
Mac mode for the whole desktop). It is a preview controlled from the CLI
(`stream start|status|view|pause|resume`, `app list|install|open|remove|sync`,
`--launch-app`, `--install-app`), the Apps page and Settings, and needs an
engine with the `window-stream` capability and a signed-in macOS user. The
Apps page manages apps through the guest (`/Applications`, `~/Applications`
and read-only system apps, with opt-in `.pkg` installation via the package
helper in Settings) and the file associations call `--install-app`. Windows
host presentation and the app registry/install/open/uninstall pipeline are
verified live; Linux Wayland/X11 backends are implemented and selected from
the session environment, with live verification pending, and host shortcuts /
file associations still need live checks on real desktops. See
[App windows and Stream mode](docs/APP-MODE.md).

</details>

<details>
<summary><strong>Does it work on ARM64?</strong></summary>

ARM64 launcher builds are experimental.

Linux ARM64 has an experimental engine channel. Windows ARM64 currently
has a launcher but no compatible upstream VM engine.

See [ARM64 beta](#arm64-beta) for details.

</details>

<details>
<summary><strong>What about macOS licensing?</strong></summary>

Apple's macOS software license restricts virtualization to Apple-branded
hardware.

Reims Studio does not grant any additional rights to use macOS.
Review and comply with the applicable Apple software license agreement.

</details>

---

## Documentation

| Document | Description |
|---|---|
| [Documentation index](docs/README.md) | Guides and technical references |
| [Architecture](docs/ARCHITECTURE.md) | Application design and runtime architecture |
| [App windows](docs/APP-MODE.md) | Stream display profile, Apps page, app library/install flows, shortcuts, CLI, `--launch-app`/`--install-app`, runtime files and preview limitations |
| [Delivered result](docs/RESULT.md) | Release artifacts, guarantees and acceptance criteria |
| [Troubleshooting](docs/TROUBLESHOOTING.md) | Doctor findings, AppImage and NixOS notes |
| [Engine bundles](docs/ENGINE.md) | Engine channels, manifests and compatibility |
| [Networking](docs/BRIDGE.md) | Bridge configuration and platform requirements |
| [MCP](docs/MCP.md) | Agent integration and tool reference |
| [Internationalization](docs/I18N.md) | Translation and RTL support |
| [Changelog](CHANGELOG.md) | Release history and changes |

## For developers

Reims Studio is a Rust 2024 workspace organized into 11 crates.

<details>
<summary><strong>Workspace structure</strong></summary>

| Crate | Responsibility |
|---|---|
| `app` | GUI, application state, CLI, MCP and VM lifecycle |
| `platform` | Host APIs, hardware probing and platform adapters |
| `core` | Shared contracts, configuration, errors and utilities |
| `engine-mgr` | Engine downloads, verification and installation |
| `guest-bridge` | Host-side clipboard, WebDAV and guest services |
| `guest-agent` | macOS guest integration |
| `packetbridge` | Ethernet bridging |
| `clip-tool` | Linux X11 and Wayland clipboard helpers |
| `vk-gpu-select` | Vulkan GPU selection layer |
| `testkit` | Test fixtures and platform parity checks |
| `xtask` | Release reports and development tooling |

</details>

<details>
<summary><strong>Where to start reading the code</strong></summary>

| Area | Entry point |
|---|---|
| Application entry | [`main.rs`](crates/app/src/main.rs) |
| Boot sequence | [`boot/`](crates/app/src/boot/) |
| User interface | [`ui/`](crates/app/src/ui/) |
| Application state | [`state/`](crates/app/src/state/) |
| Message routing | [`actions/update.rs`](crates/app/src/actions/update.rs) |
| VM lifecycle | [`vm/`](crates/app/src/vm/) |
| Engine management | [`engine-mgr/`](crates/engine-mgr/) |
| Host diagnostics | [`diagnose/`](crates/app/src/diagnose/) |
| Platform integration | [`platform/`](crates/platform/) |
| Guest communication | [`guest-bridge/`](crates/guest-bridge/) |
| Guest agent | [`guest-agent/`](crates/guest-agent/) |
| MCP server | [`mcp/`](crates/app/src/mcp/) |

The workspace includes strict Clippy checks, architecture boundary tests,
platform parity checks and generated release build reports.

</details>

Contributions are welcome.

[Contributing guidelines](CONTRIBUTING.md) ·
[Code of Conduct](CODE_OF_CONDUCT.md) ·
[Contributor License Agreement](CLA.md) ·
[Security Policy](SECURITY.md)

---

## Built on open source

Reims Studio is made possible by the work of the following projects
and their contributors.

| Project | Role |
|---|---|
| [reims-vgpu](https://github.com/steelbrain/reims-vgpu) | Virtual GPU implementation |
| [metal2vulkan](https://github.com/steelbrain/metal2vulkan) | Metal-to-Vulkan translation |
| [QEMU](https://www.qemu.org/) | Machine virtualization |
| [OpenCore](https://github.com/acidanthera/OpenCorePkg) | macOS boot environment |
| [Rust](https://www.rust-lang.org/) | Native application development |
| [iced](https://github.com/iced-rs/iced) | Cross-platform user interface |

Special thanks to [steelbrain](https://github.com/steelbrain) for
`reims-vgpu` and `metal2vulkan`.

## Support the project

If Reims Studio makes your workflow easier, you can help it grow.

- ⭐ Star the repository to help others discover it.
- 🐛 Report bugs with diagnostic information.
- 💡 Suggest improvements and new features.
- 🌍 Contribute translations.
- 📣 Share the project with other developers.

Every contribution helps, including a simple recommendation.

## License

Reims Studio is licensed under the [Apache License 2.0](LICENSE).

See [NOTICE](NOTICE) for additional attribution and licensing information.

Third-party software and Apple software remain subject to their respective
licenses.

---

<p align="center">
  <img
    src="https://github.com/user-attachments/assets/e91d7958-9525-4c4a-8185-01efdebfce9c"
    width="48"
    height="48"
    alt="Reims Studio logo">
</p>

<p align="center">
  <strong>Reims Studio</strong>
  <br>
  <sub>Native tools. Accelerated graphics. Portable virtual machines.</sub>
</p>

<p align="center">
  <a href="#reims-studio">Back to top ↑</a>
</p>
