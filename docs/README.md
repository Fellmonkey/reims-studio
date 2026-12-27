# Documentation

These documents describe **the product and the finished result**. They are public, committed to git and written in English.

| Document | Purpose |
|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | Product architecture: components, channels, portable layout, runtime model, Stream display profile/App windows, Doctor/diagnostics, UI layer, host requirements |
| [APP-MODE.md](APP-MODE.md) | App windows and Stream mode: status, requirements, CLI (`stream`, `app`), `--launch-app`/`--install-app`/tray, Apps page and app library, Settings, shortcuts/file associations, `default_view_mode`, runtime files, pause/resume, power, limitations |
| [BRIDGE.md](BRIDGE.md) | Bridge networking: NAT/Bridge/Off modes per OS, capture hub (TAP-Windows/Npcap) vs Linux TAP/`reimsbr0`, sockets, wired-only rule, guest window feed (`/windows`), guest app jobs (`/apps/*`, `/apps/root/*`), system app roots, `pkg_helper` |
| [ENGINE.md](ENGINE.md) | Engine factory: repository variables, channels and tags, targets, triggers, local reproduction, patch queue, `build-state.json` |
| [RESULT.md](RESULT.md) | Delivered result: release artifacts, first-run flow, guarantees, limitations, acceptance criteria |
| [TROUBLESHOOTING.md](TROUBLESHOOTING.md) | User-facing troubleshooting: Doctor findings, layer isolation, Recovery checklist, reporting |
| [UI_STYLE.md](UI_STYLE.md) | UI contract: stack, tokens, typography, layout rules, components, verification |
| [I18N.md](I18N.md) | Localization: Fluent bundles, locale registry/resolution, language picker, migration rollout |
| [MCP.md](MCP.md) | MCP server over stdio (`--mcp`): tools, coordinate units, default-VM limitation, client configuration |

Planned behaviour is marked as planned in the text; a claim in these documents is meant to match the code, and drift is a bug.

## Coverage at a glance

| Topic | Where |
|---|---|
| Engine channels, `patched` and `patches/` | ARCHITECTURE.md, "Engines and channels"; ENGINE.md |
| Engine build, variables, tags, local runs | ENGINE.md |
| Stream display profile, App windows / Mac mode, `stream` CLI, `default_view_mode`, `[power]` | APP-MODE.md; ARCHITECTURE.md, "Stream display profile and host application windows"; TROUBLESHOOTING.md |
| Stream runtime files (`vms/<name>/runtime/`) | ARCHITECTURE.md, "Portable layout"; APP-MODE.md; TROUBLESHOOTING.md |
| Linux presentation backends (Wayland `FocusLive` / X11 `Mirror`, session selection) | APP-MODE.md; ARCHITECTURE.md, "Stream display profile and host application windows"; TROUBLESHOOTING.md |
| Apps page, app library, install/uninstall dialogs, view controls, Settings App windows/Power/Package helper cards | APP-MODE.md; ARCHITECTURE.md, "Stream display profile and host application windows"; UI_STYLE.md |
| App registry (`runtime/apps.json`), PNG/ICO icon caches, `.apps-inbox` staging, system apps read-only, `app` CLI commands | APP-MODE.md; ARCHITECTURE.md, "Stream display profile and host application windows"; BRIDGE.md; TROUBLESHOOTING.md |
| Host shortcuts and file associations (Settings card, Windows HKCU/Start menu, Linux `.desktop`/MIME, ownership, repair/remove-all) | APP-MODE.md; ARCHITECTURE.md, "Host mutations (host integration)"; TROUBLESHOOTING.md; UI_STYLE.md |
| `--launch-app`, `--install-app`, `--tray`, pipe v4 `launch_app`/`install_app`, tray attention badge | APP-MODE.md; ARCHITECTURE.md, "Stream display profile and host application windows"; TROUBLESHOOTING.md |
| Guest app jobs (`/apps/poll` + `/apps/result`, `/apps/root/*`, allowlist, `pkg_helper` opt-in and host wiring) | BRIDGE.md, "Guest app jobs (`/apps/*` and `/apps/root/*`)"; ARCHITECTURE.md, "Stream display profile and host application windows"; APP-MODE.md |
| Guest window feed (`POST`/`GET /windows`, staleness) and legacy `/active-window` | BRIDGE.md, "Guest window feed (`/windows`)"; ARCHITECTURE.md, "Stream display profile and host application windows"; APP-MODE.md |
| Engine capability `window-stream` and keymap packaging | ENGINE.md, "Manifest capabilities"; APP-MODE.md; README.md |
| Portable flags (`ui_booting.flag`, `setup_done.flag`) | ARCHITECTURE.md, "Portable layout"; README.md |
| Host mutations and host integration cleanup (manifest, statuses, CLI, Settings card) | ARCHITECTURE.md, "Host mutations (host integration)"; README.md; TROUBLESHOOTING.md; UI_STYLE.md; BRIDGE.md |
| GPU selection (`gpu_select`) | ARCHITECTURE.md, "GPU selection"; TROUBLESHOOTING.md |
| Doctor, toasts, mandatory Recovery checklist | ARCHITECTURE.md, "Diagnostics and safety"; TROUBLESHOOTING.md |
| Headless `--check` / `--e2e` | ARCHITECTURE.md, "Diagnostics and safety"; CONTRIBUTING.md |
| MCP server (`--mcp`) | MCP.md; the tool list is cross-checked by `crates/app/tests/mcp_docs.rs` |
| Bridge networking (NAT/Bridge/Off, TAP-Windows/Npcap, TAP) | BRIDGE.md; ARCHITECTURE.md, "Runtime model"; TROUBLESHOOTING.md |
| Unattended install, provisioning, cloning, data migration | ARCHITECTURE.md; TROUBLESHOOTING.md (pause reasons, wipe-pending, backing-parent, migration marker) |
| iced 0.15 UI rules | ARCHITECTURE.md, "UI layer"; UI_STYLE.md |
| Languages, `ui_settings.toml` `language` | I18N.md |
| Quality gates and CI (Linux and Windows) | `.github/actions/rust-gates`, `.github/workflows/ci.yml`, CONTRIBUTING.md |
| Nightly ignored tests | `.github/workflows/nightly.yml` |
| Release artifacts, checksums, provenance | RESULT.md; `.github/workflows/release-app.yml` |
| Linux packaging (AppImage, Nix flake) | README.md; RESULT.md; ARCHITECTURE.md; `scripts/build_appimage.sh`; `flake.nix` |
| Launcher release channels (stable/alpha/dev) | RESULT.md; `crates/app/src/update_check` |
| Platform parity (OS/arch divergence, pure-function budget) | `platform-parity.toml`; `crates/testkit/src/parity.rs` |
| ARM64 beta (launcher assets, ARM engine channel, autoupdate mapping) | ENGINE.md, "ARM channel (beta)"; ARCHITECTURE.md, "Host requirements"; README.md |
| Release notes and history | [CHANGELOG.md](../CHANGELOG.md) |
| Vulnerability reporting | [SECURITY.md](../SECURITY.md) |

## Contributing

- [CONTRIBUTING.md](../CONTRIBUTING.md)
- [Code of Conduct](../CODE_OF_CONDUCT.md)
- [Contributor License Agreement](../CLA.md)
