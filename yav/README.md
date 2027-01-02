# yav workspace

`yav/` is an independent Cargo workspace for the rootless/guest-agent side of
Reims Studio: the wire protocol contract and, in later waves, the guest
tooling that serves it. The root workspace excludes this directory so the
separation is structural rather than a convention.

## Boundary

- This workspace has no dependency on the studio layers (application,
  platform, engine management or packet bridge), and no studio crate may
  depend on a `yav-*` package.
- Engine binaries stay external: this side reaches them only through pinned
  versions, patches, or IPC, never by linking engine code into the workspace.
- `yav-proto` is the shared contract: protocol version, envelope/header, and
  small serde models for the session, accessibility, input, surface metadata
  and file/clipboard message groups. Surface messages carry BGRA/IOSurface
  metadata; the guest does not encode H.264 or HEVC for this protocol.

## Planned layers

- `crates/proto` (`yav-proto`): Gate 0 wire contract types and validation.
- `guest/`: guest-side Rust/Swift tooling built on the contract (later waves),
  including the Swift probe and the `guest/trim` service-trim helper.
- `bench/`: standard-library-only resource measurement harness, host-side
  memory reclaim benchmark, balloon trigger/stutter policy simulator, and
  Gate 2 probe/MCP task benchmark (`resource_bench.py`, `reclaim_bench.py`,
  `balloon_policy.py`, `task_bench.py` and their `test_*.py` files).
- `VALIDATION.md`: Gate 0-3 measurement plan, forecast budgets and live guest
  procedure.

## Testing

Run the workspace tests from the repository root:

```sh
cargo test --manifest-path yav/Cargo.toml
python -m unittest discover -s yav/bench -v
python -m unittest discover -s yav/guest/trim -v
```

The workspace keeps its own `yav/Cargo.lock`, separate from the root
lockfile.
