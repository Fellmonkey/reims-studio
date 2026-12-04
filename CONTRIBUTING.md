# Contributing to Reims Studio

Reims Studio is a portable launcher and diagnostic center for `reims-vgpu`. The launcher uses stable Rust. It talks to the engine as an external process; it never links against it.

## Prerequisites

- Rust stable via `rustup`, with `rustfmt` and `clippy`.
- Windows: MSVC Build Tools and Windows SDK. Linux: `build-essential` and `pkg-config`.
- `cargo-nextest` and `cargo-deny`, for example through `taiki-e/install-action` or `cargo install --locked cargo-nextest cargo-deny`. `cargo-audit` is no longer used: dependency policy has one source, `deny.toml`.

## Quick start

The gate list has one source: [`.github/actions/rust-gates`](.github/actions/rust-gates/action.yml). CI and the release workflow call it; this section is a convenience copy. If the two disagree, the action wins.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo nextest run --workspace --profile ci --locked
cargo test --workspace --doc --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked
cargo deny check
cargo metadata --locked --no-deps --format-version 1 > /dev/null
cargo package --list --workspace --locked > /dev/null
```

PowerShell uses `$env:RUSTDOCFLAGS = "-D warnings"; cargo doc ...`. `--locked` is mandatory everywhere so a gate cannot quietly rewrite `Cargo.lock`.

What CI adds on top (see `.github/workflows/ci.yml`):

- a Windows job that compiles and tests `cfg(windows)` code and builds the release binary;
- an MSRV job that checks the workspace with the version in `Cargo.toml` (`rust-version`);
- a scripts job: `bash -n`, ShellCheck (errors), `actionlint`, `yamllint -c .github/yamllint.yml .github`, `python -m compileall`, `python -m unittest discover -s scripts/tests -v`, and the Python-to-Rust contract test once it exists;
- `.github/workflows/nightly.yml`, which runs the ignored GPU, network and binary tests with the `nightly` nextest profile.

Changed shell scripts, workflows or Python are covered by the scripts job, so run the equivalent commands locally: `shellcheck --severity=error scripts/ci/*.sh`, `actionlint`, `yamllint -c .github/yamllint.yml .github`, `python -m unittest discover -s scripts/tests -v`.

## Headless checks

The GUI needs a display; the launcher also runs without one:

```bash
REIMS_PORTABLE_DIR=/path/to/ReimsStudio cargo run -p reims-studio -- --check
REIMS_PORTABLE_DIR=/path/to/ReimsStudio cargo run -p reims-studio -- --e2e
```

`--check` validates the selected engine, manifest, OVMF pair and the rendered QEMU command. `--e2e` additionally re-hashes the engine archive. Without `REIMS_PORTABLE_DIR` the current directory is used. `crates/app/tests/e2e.rs` builds a fixture folder and asserts both modes, including a corrupted-archive failure; `scripts/e2e_harness.py` runs the same flow against a built binary and is used by the release workflow.

## UI changes

The launcher's UI follows one contract: [docs/UI_STYLE.md](docs/UI_STYLE.md)
— stack, tokens, typography, layout rules, components and verification.

- Read `docs/UI_STYLE.md` before touching `crates/app/src/ui/**`. A change that
  contradicts the contract must update the document in the same pull request.
- Screen code stays pure: no per-screen state, no `update` inside the UI; all
  mutable state lives in `Studio`.
- Every user-visible UI change attaches screenshots in both themes (dark and
  light) at the default window size to the pull request description.
- Automated screenshot tests are planned but not landed yet; until they land,
  manual screenshot review is part of the review checklist.

## Working on the engine

The engine factory is separate from the launcher and never builds on a user machine. Read [docs/ENGINE.md](docs/ENGINE.md) before touching `.github/workflows/build-engines.yml` or `scripts/ci/**`: it documents the repository variables (`VGPU_REF`, `QEMU_REF`, `QEMU_REF_WINDOWS`), channel and tag naming, the patch queue, the ephemeral upstream mutations and `build-state.json`.

## Core rules

- Do not add `reims-vgpu`, `metal2vulkan` or `reims-util` as Cargo dependencies.
- Do not edit upstream engines. New flags go into `EngineAdapter` and `manifest.abi_version`; new crash signatures go into the catalog (currently the test fixture `crates/core/tests/fixtures/signatures.json`, which is not released).
- Update public docs with user-facing changes, and add a `CHANGELOG.md` entry under `Unreleased` for any behaviour a user can observe.
- UI changes follow `docs/UI_STYLE.md`; a rule change updates the document in the same pull request, and user-visible changes attach dark/light screenshots.
- Unit tests use fixtures. No network CDN in unit tests; network and GPU tests are marked ignored and run by the nightly workflow.

## Pull requests

- Title: `Area: what changed (#issue)`. The first word is the area: `CI`, `Core`, `Platform`, `Engine`, `Studio`, `Docs`, `Test`, `Release`. Use a third-person verb. Do not open an issue for your own work; do so only when the task comes from other people.
- One change per pull request. A pull request with several changes or without an agreed task is closed; reopen it after splitting.
- Anything larger than a small fix needs an agreed issue first.
- Commits are signed and verified. GitHub shows `Verified`. Unsigned commits are not accepted.
- An AI agent is not a contributor. A person is the author and owns the change. AI tools may be used, but the description must state whether they were used, which parts they wrote, and why.
- Every bug fix adds a named regression check that fails without the fix and passes with it. The check is a test function named `regression_<area>_<number>` matching its row in `tests/regressions.tsv`, for example the row `local/003` maps to `regression_local_003`. Add the row with one line on what broke and the issue or pull request that reports it. Removing a name from that file is an error.
- Structural changes in hot paths include a before and after measurement on the same host: `cargo test --release`, a timing loop, or a profiling trace. The workspace has no criterion benches and you do not need to add one; a measurement that can be repeated is enough.
- A bug report without a reproduction on a real machine may be closed. Include exact commands, a minimal `vm.toml`, and captured output.

## Review checklist

- [ ] One change, title in the required form.
- [ ] Commits are signed and verified.
- [ ] The gates in `.github/actions/rust-gates` pass, plus the Windows, MSRV and scripts jobs.
- [ ] Public docs match the delivered behavior and `CHANGELOG.md` is updated.
- [ ] UI changes match `docs/UI_STYLE.md`, with dark/light screenshots attached.
- [ ] AI tool use is disclosed in the description.
- [ ] Bug fixes include a named regression check present in `tests/regressions.tsv`.
- [ ] Hot-path changes include a repeatable before and after measurement.

By submitting a contribution you agree to the [Contributor License Agreement](CLA.md). Participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md). Security issues go through [SECURITY.md](SECURITY.md), never a public pull request.
