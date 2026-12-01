# Documentation

These documents describe **the product and the finished result**. They are public, committed to git and written in English.

| Document | Purpose |
|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | Product architecture: components, channels, portable layout, runtime model, Doctor/diagnostics, UI layer, host requirements |
| [RESULT.md](RESULT.md) | Delivered result: release artifacts, first-run flow, guarantees, limitations, acceptance criteria |
| [TROUBLESHOOTING.md](TROUBLESHOOTING.md) | User-facing troubleshooting: Doctor findings, layer isolation, Recovery checklist, reporting |

Planned behaviour is marked as planned in the text; a claim in these documents is meant to match the code, and drift is a bug.

## Coverage at a glance

| Topic | Where |
|---|---|
| Engine channels, `patched` and `patches/` | ARCHITECTURE.md, "Engines and channels" |
| Portable flags (`ui_booting.flag`, `setup_done.flag`) | ARCHITECTURE.md, "Portable layout"; README.md |
| GPU selection (`gpu_select`) | ARCHITECTURE.md, "GPU selection"; TROUBLESHOOTING.md |
| Doctor, toasts, mandatory Recovery checklist | ARCHITECTURE.md, "Diagnostics and safety"; TROUBLESHOOTING.md |
| Headless `--check` / `--e2e` | ARCHITECTURE.md, "Diagnostics and safety"; CONTRIBUTING.md |
| iced 0.14 UI rules | ARCHITECTURE.md, "UI layer" |
| Quality gates and Windows CI | ARCHITECTURE.md, CONTRIBUTING.md, `.github/actions/rust-gates` |

## Contributing

- [CONTRIBUTING.md](../CONTRIBUTING.md)
- [Code of Conduct](../CODE_OF_CONDUCT.md)
- [Contributor License Agreement](../CLA.md)