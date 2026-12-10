# Documentation

These documents describe **the product and the finished result**. They are public, committed to git and written in English.

| Document | Purpose |
|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | Product architecture: components, channels, portable layout, runtime model, Doctor/diagnostics, UI layer, host requirements |
| [ENGINE.md](ENGINE.md) | Engine factory: repository variables, channels and tags, targets, triggers, local reproduction, patch queue, `build-state.json` |
| [RESULT.md](RESULT.md) | Delivered result: release artifacts, first-run flow, guarantees, limitations, acceptance criteria |
| [TROUBLESHOOTING.md](TROUBLESHOOTING.md) | User-facing troubleshooting: Doctor findings, layer isolation, Recovery checklist, reporting |
| [UI_STYLE.md](UI_STYLE.md) | UI contract: stack, tokens, typography, layout rules, components, verification |
| [I18N.md](I18N.md) | Localization: Fluent bundles, locale registry/resolution, language picker, migration rollout |

Planned behaviour is marked as planned in the text; a claim in these documents is meant to match the code, and drift is a bug.

## Coverage at a glance

| Topic | Where |
|---|---|
| Engine channels, `patched` and `patches/` | ARCHITECTURE.md, "Engines and channels"; ENGINE.md |
| Engine build, variables, tags, local runs | ENGINE.md |
| Portable flags (`ui_booting.flag`, `setup_done.flag`) | ARCHITECTURE.md, "Portable layout"; README.md |
| GPU selection (`gpu_select`) | ARCHITECTURE.md, "GPU selection"; TROUBLESHOOTING.md |
| Doctor, toasts, mandatory Recovery checklist | ARCHITECTURE.md, "Diagnostics and safety"; TROUBLESHOOTING.md |
| Headless `--check` / `--e2e` | ARCHITECTURE.md, "Diagnostics and safety"; CONTRIBUTING.md |
| iced 0.15 UI rules | ARCHITECTURE.md, "UI layer"; UI_STYLE.md |
| Languages, `ui_settings.toml` `language` | I18N.md |
| Quality gates and CI (Linux and Windows) | `.github/actions/rust-gates`, `.github/workflows/ci.yml`, CONTRIBUTING.md |
| Nightly ignored tests | `.github/workflows/nightly.yml` |
| Release artifacts, checksums, provenance | RESULT.md; `.github/workflows/release-app.yml` |
| Release notes and history | [CHANGELOG.md](../CHANGELOG.md) |
| Vulnerability reporting | [SECURITY.md](../SECURITY.md) |

## Contributing

- [CONTRIBUTING.md](../CONTRIBUTING.md)
- [Code of Conduct](../CODE_OF_CONDUCT.md)
- [Contributor License Agreement](../CLA.md)
