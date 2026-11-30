# Reims Studio

Reims Studio is a portable launcher, engine manager and diagnostic center for macOS Tahoe on Windows and Linux with `reims-vgpu` and a patched QEMU fork.

The launcher contains no emulator, Metal translator or video decoder. Those live in the engine bundle.

```text
Launcher ── CLI / env / stderr / QMP ──> Engine bundle
   │                                       │
   ├─ GUI on tiny-skia                     ├─ qemu-system-x86_64
   ├─ host checks and VM setup             ├─ reims-vgpu-compile
   └─ diagnostics                          └─ firmware and guest assets
```

## Guarantees

- Zero compilation on the user machine. Engine archives ship as `.tar.zst` files from GitHub Releases; their exact size is published per engine in `index.json` (the v1 bundles landed in the 150–300 MB range).
- The UI uses `tiny-skia`: 0 MB VRAM, 0% GPU, no redraw loop. It works in 16-bit RDP.
- The folder is portable: every path is relative to the launcher, names stay UTF-8 with a `longPathAware` manifest, and no admin rights are needed when it moves between Windows and Linux, Intel and AMD. An unclean exit leaves `ui_booting.flag`; a finished wizard sets `setup_done.flag`. There is no separate `portable.flag`. `FAT32` is not supported.
- The VM uses a fixed `q35` map, UTC RTC with host clock, `threads=1` and NVMe at `addr=0xa`.

## Measurements

Idle figures come from one clean Windows 11 x64 host (VM stopped, stable build, five minutes after the first frame): `Get-Process reims-studio | Select-Object WorkingSet64` reports the 15–25 MB range, and Task Manager shows 0% GPU with `tiny-skia`. On Linux the equivalent is `ps -o rss= -p <pid>`. Treat them as order-of-magnitude: the authoritative archive sizes are the `archive_size` values in the published `index.json`, and the launcher's own RSS is what your host reports for the same build.

## Supported hosts

| Host | Requirement |
|---|---|
| Windows 10/11 x64 | MSVC build, UTF-8 and `longPathAware` manifest, `asInvoker` |
| Linux x86-64 | glibc baseline from Ubuntu 22.04 |

## Documentation

- [Documentation index](docs/README.md)
- [Product architecture](docs/ARCHITECTURE.md)
- [Engine build](docs/ENGINE.md)
- [Delivered result](docs/RESULT.md)
- [Troubleshooting](docs/TROUBLESHOOTING.md)
- [Changelog](CHANGELOG.md)

## Contributing

- [CONTRIBUTING.md](CONTRIBUTING.md)
- [Security policy](SECURITY.md)
- [Code of Conduct](CODE_OF_CONDUCT.md)
- [Contributor License Agreement](CLA.md)

## License

Licensed under [Apache-2.0](LICENSE). See [NOTICE](NOTICE).

