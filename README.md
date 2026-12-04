# Reims Studio

<p align="center">
  <img src="crates/app/assets/reims-banner.svg" alt="Reims Studio banner" width="100%">
</p>

**Run macOS Tahoe on Windows and Linux without building anything.**

Reims Studio is a portable launcher that takes care of the routine: it checks your PC, downloads a ready-made engine, verifies it, and starts the VM. The only download left to you is macOS itself.

- **Works on Windows and Linux.** The same folder, both systems, x86-64.
- **Tiny footprint.** The launcher idles at roughly 15–25 MB of RAM and 0% GPU, and stays usable over 16-bit Remote Desktop.
- **No compilation, ever.** Engines ship prebuilt from GitHub Releases, about 41 MB for Windows and 36 MB for Linux, verified by SHA-256 before they run.
- **Portable.** One folder, nothing to install. Move it to another PC and the VM moves with it.

## How it works

1. **Run the launcher.** Doctor checks virtualization, memory, GPU and drivers, and fixes common issues in one click.
2. **Pick an engine.** The launcher downloads and verifies a prebuilt bundle from GitHub Releases.
3. **Download macOS.** The installer comes straight from Apple.
4. **Create and start your VM.** OpenCore, disk and firmware are set up automatically.

## Compared to a browser-runtime launcher

| | Reims Studio | Browser-runtime launcher |
|---|---|---|
| Hosts | Windows 10/11 + Linux x86-64 | Windows-focused |
| Launcher memory | 15–25 MB | hundreds of MB typical |
| UI rendering | tiny-skia, 0% GPU | composited on the GPU |
| Setup | portable folder, no installer | runtime install required |
| Engines | verified prebuilt archives | component-by-component setup |

## Requirements

- Windows 10/11 x64 or Linux x86-64
- Virtualization enabled in BIOS (WHPX on Windows, KVM on Linux)
- A GPU with Vulkan 1.3 for hardware acceleration; otherwise the VM falls back to VMware SVGA

Tested on Windows 10 with an Intel Pentium Gold 7505 (2020) and on Windows 11 with an AMD Ryzen 7 5800X (2020).

## FAQ

**Is it legal to run macOS on non-Apple hardware?** The macOS license permits virtualization only on Apple hardware, so use it for personal study and research. Reims Studio distributes no Apple files; installers are downloaded by your machine directly from Apple.

**What do I need for GPU acceleration?** A Vulkan 1.3-capable GPU: most discrete GPUs and newer integrated graphics. Older GPUs still work through the built-in safe mode.

**Does it touch my system?** The launcher runs from a portable folder: no installation, no services, no registry changes. Administrator rights are used only for optional host fixes you approve.

## Documentation

Technical details, engine builds and troubleshooting live in [docs](docs/README.md). Changes are tracked in the [Changelog](CHANGELOG.md).

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Contributor License Agreement](CLA.md)

## License

Licensed under [Apache-2.0](LICENSE). See [NOTICE](NOTICE).
