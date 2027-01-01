#![expect(
    clippy::expect_used,
    reason = "architecture ratchet failures must fail loudly with the offending file named"
)]
//! Architecture boundary checks.
//!
//! These tests are ratchets, not prose: each rule names the files allowed
//! to cross a boundary today, and a new crossing fails the build until it
//! is added to the allowlist on purpose, in the same change that adds it.
//! The crate dependency graph already stops most layering mistakes; these
//! checks cover what Cargo cannot see — raw Win32 bindings, process
//! spawning, console printing, and UI code reaching for the outside world.

use std::path::{Path, PathBuf};

use reims_testkit::source::strip_cfg_test_regions;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Every `.rs` file under `crates/<crate>/src`, recursively.
fn src_files(root: &Path) -> Vec<PathBuf> {
    let crates = root.join("crates");
    let mut found = Vec::new();
    let mut stack = vec![crates];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && path
                    .ancestors()
                    .any(|ancestor| ancestor.file_name().is_some_and(|name| name == "src"))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn offenders(root: &Path, files: &[PathBuf], needle: &str, allow: &[&str]) -> Vec<String> {
    let mut needed = Vec::new();
    let mut bad = Vec::new();
    for path in files {
        let rel = relative(root, path);
        if strip_cfg_test_regions(&read(path)).contains(needle) {
            if allow.contains(&rel.as_str()) {
                needed.push(rel);
            } else {
                bad.push(rel);
            }
        }
    }
    // An allowlist entry is a ratchet, not a comment: it must still name a
    // real offender. A split or a refactor that removes the last crossing
    // makes the entry stale, and a stale entry silently disables the rule
    // for that file forever.
    let stale: Vec<&str> = allow
        .iter()
        .copied()
        .filter(|entry| !needed.iter().any(|path| path == entry))
        .collect();
    assert!(
        stale.is_empty(),
        "stale allowlist entries (file gone or no longer crossing the boundary):\n{}",
        stale.join("\n")
    );
    bad
}

/// Console-print needles: `print!` is a substring of `eprint!` and
/// `println!` a substring of `eprintln!`, so two needles cover all four
/// spellings. (A lone `print!` needle would miss `println!`/`eprintln!`:
/// the `ln` sits between `print` and the `!`.)
const PRINT_NEEDLES: &[&str] = &["print!", "println!", "dbg!"];

fn line_prints(line: &str) -> bool {
    PRINT_NEEDLES.iter().any(|needle| line.contains(needle))
}

#[test]
fn win32_bindings_stay_in_the_platform_layer() {
    let root = workspace_root();
    let files = src_files(&root);
    let mut bad = Vec::new();
    // The whole platform crate is the Win32 layer. In the app crate only
    // the pre-existing OS glue files may name the bindings directly:
    // named-pipe plumbing, the console detach shim, and the pipe client.
    const APP_ALLOWLIST: &[&str] = &[
        "crates/app/src/console.rs",
        "crates/app/src/pipe_proto.rs",
        // Test-only sibling of pipe_proto.rs (moved out to stay under the
        // inline-test cap). Its Windows pipe-mode tests name `windows_sys`
        // directly; as a separate file it is outside the inline
        // #[cfg(test)] stripping, the same convention as bridge/tests.rs.
        "crates/app/src/pipe_proto/tests.rs",
        "crates/app/src/pipe_server.rs",
        // Test-only: bridge/tests.rs, split out of bridge/mod.rs by
        // I5. Its locked-drop-file fixture opens the source with an
        // exclusive CreateFileW share-mode-0 lock (and CloseHandle)
        // inside a #[cfg(windows)] #[test]; as a separate file it is
        // outside the inline #[cfg(test)] stripping (the same
        // convention as the flow_tests/engine.rs entries below).
        "crates/app/src/bridge/tests.rs",
        // Testkit parity scanner: names `windows_sys` as one of the
        // impurity tokens it searches for in gated bodies. It is a
        // table entry (a string literal), not a binding use.
        "crates/testkit/src/parity/mod.rs",
    ];
    let mut needed = Vec::new();
    for path in &files {
        let rel = relative(&root, path);
        if rel.starts_with("crates/platform/") {
            continue;
        }
        if !strip_cfg_test_regions(&read(path)).contains("windows_sys") {
            continue;
        }
        if APP_ALLOWLIST.contains(&rel.as_str()) {
            needed.push(rel);
        } else {
            bad.push(rel);
        }
    }
    let stale: Vec<&&str> = APP_ALLOWLIST
        .iter()
        .filter(|entry| !needed.iter().any(|path| path.as_str() == **entry))
        .collect();
    assert!(
        stale.is_empty(),
        "stale win32 allowlist entries (file gone or no longer naming the bindings):\n{stale:?}"
    );
    assert!(
        bad.is_empty(),
        "windows_sys used outside the platform layer:\n{}",
        bad.join("\n")
    );
}

#[test]
fn vulkan_loader_stays_in_the_platform_layer() {
    let root = workspace_root();
    let files = src_files(&root);
    // The whole platform crate is the Vulkan host-API layer; vk-gpu-select
    // is the standalone Vulkan layer and names the loader entry points it
    // implements. No other crate may name ash or call the loader directly.
    // Existing exceptions go here as (path, reason) pairs, each a ratchet:
    // a stale entry (file gone or no longer naming any loader token) fails
    // the build until it is removed.
    const ALLOWLIST: &[(&str, &str)] = &[];
    const NEEDLES: &[&str] = &[
        "Entry::load",
        "vkGetInstanceProcAddr",
        "vkGetDeviceProcAddr",
        "vkCreateInstance",
        "vkDestroyInstance",
        "vkEnumerateInstanceVersion",
        "vkEnumeratePhysicalDevices",
        "vkGetPhysicalDeviceProperties",
        "vkNegotiateLoaderLayerInterfaceVersion",
        "vulkan-1.dll",
        "libvulkan.so",
    ];
    // `ash::` as a plain substring also matches `std::hash::`, so the crate
    // path is matched with an identifier boundary instead.
    fn names_ash(text: &str) -> bool {
        text.match_indices("ash::").any(|(index, _)| {
            !text[..index]
                .chars()
                .next_back()
                .is_some_and(|previous| previous.is_ascii_alphanumeric() || previous == '_')
        })
    }
    let mut bad = Vec::new();
    let mut needed: Vec<&str> = Vec::new();
    for path in &files {
        let rel = relative(&root, path);
        if rel.starts_with("crates/platform/") || rel.starts_with("crates/vk-gpu-select/") {
            continue;
        }
        let text = strip_cfg_test_regions(&read(path));
        if !names_ash(&text) && !NEEDLES.iter().any(|needle| text.contains(needle)) {
            continue;
        }
        match ALLOWLIST.iter().find(|(entry, _)| *entry == rel.as_str()) {
            Some((entry, reason)) => {
                assert!(
                    !reason.trim().is_empty(),
                    "Vulkan loader allowlist entry {entry} must carry a written reason"
                );
                if !needed.contains(entry) {
                    needed.push(entry);
                }
            }
            None => bad.push(rel),
        }
    }
    let stale: Vec<&str> = ALLOWLIST
        .iter()
        .map(|(entry, _)| *entry)
        .filter(|entry| !needed.contains(entry))
        .collect();
    assert!(
        stale.is_empty(),
        "stale Vulkan loader allowlist entries (file gone or no longer naming the loader API):\n{}",
        stale.join("\n")
    );
    assert!(
        bad.is_empty(),
        "Vulkan loader API named outside the platform layer (keep ash and loader entry points behind reims-platform):\n{}",
        bad.join("\n")
    );
    // The manifest edge is part of the boundary too: only the platform crate
    // (or the standalone Vulkan layer) may depend on ash.
    let workspace_toml = read(&root.join("Cargo.toml"));
    for dir in workspace_members(&workspace_toml) {
        let manifest_rel = format!("{dir}/Cargo.toml");
        let cargo_toml = read(&root.join(&manifest_rel));
        if section_references_dep(&dependencies_section(&cargo_toml), "ash") {
            assert!(
                manifest_rel == "crates/platform/Cargo.toml"
                    || manifest_rel == "crates/vk-gpu-select/Cargo.toml",
                "{manifest_rel}: ash dependency is allowed only in reims-platform or vk-gpu-select"
            );
        }
    }
}

#[test]
fn process_spawning_stays_in_known_modules() {
    let root = workspace_root();
    let files = src_files(&root);
    // Every module that legitimately shells out today. A new entry here is
    // a deliberate decision (the host-action modules own their commands);
    // anywhere else, spawning belongs behind one of these doors.
    const ALLOWLIST: &[&str] = &[
        // actions/ctl split: mod.rs owns the CtlClient command plumbing
        // and the create/register command, lifecycle.rs the start/heal
        // paths, probe.rs the `--help` capability probes.
        "crates/app/src/actions/ctl/mod.rs",
        "crates/app/src/actions/ctl/lifecycle.rs",
        "crates/app/src/actions/ctl/probe.rs",
        // Test-only: submodule of the `#[cfg(test)] mod flow_tests`
        // (lib.rs), split out of flow_tests.rs in the flow_tests split.
        // Its #[test] fns spawn the bundled reims-util, a failing
        // shim script, and probe env configuration. They live in a
        // separate file, so `offenders`' inline #[cfg(test)] stripping
        // cannot see the gate — hence this explicit entry (the same
        // convention the pre-split flow_tests.rs entry used).
        "crates/app/src/flow_tests/engine.rs",
        // disk/compact.rs owns create_overlay's `qemu-img create` spawn
        // and disk/resize.rs owns resize_disk's `qemu-img resize` spawn,
        // both moved verbatim from disk.rs in the disk split.
        // disk/import.rs spawns only through qimg::convert_checked, so
        // it needs no entry of its own.
        "crates/app/src/disk/compact.rs",
        "crates/app/src/disk/resize.rs",
        // Test-only: cli_cmd/create/tests.rs, split out of create.rs
        // in the create split. Its import-coverage test spawns the
        // resolved reims-ctl shim (which no .exe name can shadow on
        // Windows) to drive the register seam; as a separate file it
        // is outside `offenders`' inline #[cfg(test)] stripping.
        "crates/app/src/cli_cmd/create/tests.rs",
        // Test-only: bridge/tests.rs, split out of bridge/mod.rs by
        // I5. Its FIFO fixture spawns `mkfifo` on Unix; as a separate
        // file it is outside `offenders`' inline stripping.
        "crates/app/src/bridge/tests.rs",
        // Test-only: cpu/tests.rs, split out of platform cpu.rs by
        // I3. Its unix-only test builds a real ExitStatus by running
        // `sh -c "exit 3"` (the only way to obtain one) to pin the
        // taskset-exited wording; as a separate file it is outside
        // the inline stripping.
        "crates/platform/src/cpu/tests.rs",
        "crates/app/src/installer.rs",
        "crates/app/src/snapshot.rs",
        "crates/app/src/update_check/install.rs",
        // vm/create.rs owns `provision_vm`'s spawns, moved verbatim
        // from vm.rs in the vm split: the bundled reims-util firmware
        // setup and the qemu-img system-disk creation run there.
        "crates/app/src/vm/create.rs",
        // Test-only: the guest-window live probe, split out of
        // guest_window.rs into its own file behind
        // `#[cfg(test)] mod tests` (guest_window/mod.rs). It spawns
        // powershell.exe for a real WinForms probe window; as a
        // separate file it is outside `offenders`' inline stripping,
        // so it needs this explicit entry.
        "crates/platform/src/guest_window/tests.rs",
        // Dev-only test-helper crate (dev-dependencies only,
        // publish = false by its Cargo.toml): `make_symlink`'s
        // `mklink /J` junction fallback and the write_executable
        // shim self-check spawn by design — shared test plumbing,
        // never production code.
        "crates/testkit/src/lib.rs",
        // qimg.rs owns the single `qemu-img info` invocation shared by
        // disk compaction and snapshot listing (deduplicated from both).
        "crates/app/src/qimg.rs",
        // proc.rs is platform's shared bounded tool runner + PATH
        // lookup; clipboard.rs/monitors.rs delegate their spawns here.
        "crates/platform/src/proc.rs",
        // reims-clip-tool delegates to wl-copy/wl-paste on pure Wayland
        // sessions (no reachable X server) by design (the bundled helper owns
        // the session-tool choice) and self-spawns its serving daemon
        // (x11/daemon.rs).
        "crates/clip-tool/src/wayland.rs",
        "crates/clip-tool/src/x11/daemon.rs",
        // The share module owns the mount machine's spawns (the
        // `mount_webdav` fd-3 credential attempt; listing/probe/
        // unmount go through agent.rs's bounded runner). Split
        // out of agent.rs for the same line cap.
        "crates/guest-agent/src/agent/share.rs",
        // The supervision module owns the resident helpers' spawns
        // (phase 2e: the wingeom FIFO helper + reader thread, the
        // overlayd spawn, and the `ps`/`mkfifo` liveness probes).
        // Split out of agent.rs for the same line cap.
        "crates/guest-agent/src/agent/supervision.rs",
        // Testkit parity scanner: names `Command::new(` as one of the
        // impurity tokens it searches for in gated bodies. It is a
        // table entry (a string literal), not a spawn.
        "crates/testkit/src/parity/mod.rs",
        // Test-only sibling of qmp.rs (moved out for the inline-test cap):
        // its fake QMP server runs a stub executable written by testkit, so
        // as a separate file it is outside the inline #[cfg(test)] strip.
        "crates/app/src/qmp/tests.rs",
        // The app-jobs bounded runner owns the argv-only subprocess helper
        // (`hdiutil`, `ditto`, `installer`, `diskutil`, `codesign`, ...);
        // the platform-free app-jobs core reaches it only through the
        // platform seam.
        "crates/guest-agent/src/apps/exec.rs",
        // The root guest-tools daemon owns its host commands by design
        // (`stat`/`dscl`/`id` for the console user, `launchctl` for the
        // per-user agent). It is the one door for that daemon; everything
        // else in the crate goes through the seams.
        "crates/guest-agent/src/tools_daemon/host.rs",
        // The manual agent entry point owns the one `launchctl bootout` that
        // stops a stale LaunchAgent copy before taking the instance lock, so
        // two agents never race over mount and drag state. Everything else
        // in the agent goes through the supervisor's seams.
        "crates/guest-agent/src/bin/guest-agent.rs",
        // The detached per-VM headless bridge daemon spawns this same
        // executable in `--serve-bridge` mode with null stdio, so CLI-started
        // VMs keep serving `/tools` and `/bootstrap` after the CLI exits.
        "crates/app/src/bridge/service.rs",
    ];
    let bad = offenders(&root, &files, "Command::new(", ALLOWLIST);
    assert!(
        bad.is_empty(),
        "process spawning in a new module (add it to the allowlist deliberately):\n{}",
        bad.join("\n")
    );
}

#[test]
fn ui_layer_does_not_spawn_processes() {
    let root = workspace_root();
    let files: Vec<PathBuf> = src_files(&root)
        .into_iter()
        .filter(|path| relative(&root, path).starts_with("crates/app/src/ui/"))
        .collect();
    // Nothing in the widget layer may reach for a subprocess: the OS
    // appearance probe moved behind `crate::output`, so the allowlist is
    // empty on purpose.
    let bad = offenders(&root, &files, "Command::new(", &[]);
    assert!(
        bad.is_empty(),
        "the UI layer spawns processes outside its appearance probe:\n{}",
        bad.join("\n")
    );
}

#[test]
fn console_printing_stays_at_the_cli_surface() {
    let root = workspace_root();
    let files = src_files(&root);
    // The headless entry points print; library code reports through the
    // log buffer and return values instead. Doc-comment examples are not
    // printing and are skipped line by line.
    const ALLOWLIST: &[&str] = &[
        "crates/app/src/boot/mod.rs",
        "crates/app/src/cli_cmd.rs",
        // Test-only: submodule of the `#[cfg(test)] mod flow_tests`
        // (lib.rs), split out of flow_tests.rs in the flow_tests
        // split. Its ignored #[test] fns eprintln! honest skip
        // reasons (no local engine bundle, REIMS_TEST_CTL/UTIL unset)
        // instead of failing on hosts without those fixtures.
        "crates/app/src/flow_tests/engine.rs",
        // Test-only: the guest-window live probe behind
        // `#[cfg(test)] mod tests` (guest_window/mod.rs), split out
        // of guest_window.rs. Its eprintln! lines are the probe's
        // skip guards (non-interactive Services session, PowerShell
        // unavailable, no window within 30s) — test diagnostics,
        // never production output.
        "crates/platform/src/guest_window/tests.rs",
        // The stdio MCP server must write only to stderr: its call audit
        // (`tool=… vm=… len=…`, no text or pixels) goes there so stdout
        // stays pure NDJSON JSON-RPC. The print ratchet does not
        // distinguish `println!` from `eprintln!` (substring needles),
        // so these files are allowlisted whole — `println!` in the MCP
        // server remains forbidden by protocol: it would corrupt the
        // stream. mod.rs holds the call-audit `eprintln!` (audit_log);
        // protocol.rs holds the `run` usage/error `eprintln!`.
        "crates/app/src/mcp/mod.rs",
        "crates/app/src/mcp/protocol.rs",
        // The guest-agent DNS proxy is a launchd daemon: it writes only
        // to its stderr log (a config-reload failure there), never to
        // stdout, which its wire protocol does not use. The print
        // ratchet does not distinguish `println!` from `eprintln!`
        // (substring needles), so this file is allowlisted whole —
        // `println!` in dns_proxy.rs remains forbidden by protocol:
        // stdout is not the daemon's log surface.
        "crates/guest-agent/src/dns_proxy.rs",
        // Same daemon rule for the agent's state-publish paths: a lost
        // sync-state rename (share.rs) or a lost marker write (typed.rs)
        // is reported to stderr instead of being discarded, and stderr is
        // the launchd log surface. `println!` there remains forbidden by
        // protocol: stdout is not the daemon's log surface. The drag
        // watcher's failure to start (macos.rs) is the same daemon log.
        "crates/guest-agent/src/agent/share.rs",
        "crates/guest-agent/src/agent/typed.rs",
        "crates/guest-agent/src/macos.rs",
        // reims-clip-tool is a headless CLI binary by design: its
        // stdout/stderr IS the xclip-compatible interface.
        "crates/clip-tool/src/main.rs",
        "crates/clip-tool/src/x11/mod.rs",
        "crates/clip-tool/src/x11/daemon.rs",
        // xtask is a dev-only task runner CLI (publish = false): usage,
        // progress and errors on stdout/stderr are its whole interface.
        "crates/xtask/src/main.rs",
    ];
    let mut bad = Vec::new();
    let mut needed = Vec::new();
    for path in &files {
        let rel = relative(&root, path);
        if ALLOWLIST.contains(&rel.as_str()) || rel.contains("/bin/") {
            continue;
        }
        for line in strip_cfg_test_regions(&read(path)).lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            // `print!`/`println!` cover eprint!/eprintln! as substrings.
            if line_prints(trimmed) {
                bad.push(rel.clone());
                break;
            }
        }
    }
    for entry in ALLOWLIST {
        let path = root.join(entry);
        if path.exists()
            && strip_cfg_test_regions(&read(&path))
                .lines()
                .any(|line| line_prints(line.trim_start()) && !line.trim_start().starts_with("//"))
        {
            needed.push(*entry);
        }
    }
    let stale: Vec<&&str> = ALLOWLIST
        .iter()
        .filter(|entry| !needed.iter().any(|path| *path == **entry))
        .collect();
    assert!(
        stale.is_empty(),
        "stale print allowlist entries (file gone or no longer printing):\n{stale:?}"
    );
    assert!(
        bad.is_empty(),
        "console printing outside the CLI surface:\n{}",
        bad.join("\n")
    );
}

/// Normalizes a TOML table header: text up to the first `]` (which
/// drops any trailing comment), with all whitespace outside quoted
/// segments removed, so `[ target . 'cfg(windows)' . dependencies ]`
/// and `[target.'cfg(windows)'.dependencies]` are the same header.
/// `[dependencies] # pinned` normalizes to `[dependencies]`.
fn normalize_header(line: &str) -> String {
    let trimmed = line.trim();
    let Some(end) = trimmed.find(']') else {
        return trimmed.to_owned();
    };
    let head = &trimmed[..=end];
    let mut out = String::with_capacity(head.len());
    let mut in_single = false;
    let mut in_double = false;
    for c in head.chars() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                out.push(c);
            }
            '"' if !in_single => {
                in_double = !in_double;
                out.push(c);
            }
            c if c.is_whitespace() && !in_single && !in_double => {}
            c => out.push(c),
        }
    }
    out
}

/// Whether a TOML header opens a dependency table whose edges the crate
/// DAG scan must see: the plain `[dependencies]` / `[dev-dependencies]`
/// (and `[build-dependencies]`, under the same logic), the workspace
/// `[workspace.dependencies]`, plus the target-scoped spellings
/// `[target.'cfg(...)'.dependencies]` (and their dev/build variants),
/// where a banned crate could otherwise hide behind a cfg gate.
fn is_dependency_section(header: &str) -> bool {
    matches!(
        header,
        "[dependencies]"
            | "[dev-dependencies]"
            | "[build-dependencies]"
            | "[workspace.dependencies]"
    ) || (header.starts_with("[target.")
        && (header.ends_with(".dependencies]")
            || header.ends_with(".dev-dependencies]")
            || header.ends_with(".build-dependencies]")))
}

/// Whether one dependency-table line references crate `dep`: as its key
/// (`dep = ...`, quoted `"dep" = ...` / `'dep' = ...` with spaces
/// stripped, or a dotted `dep.… = ...`), or as the `package = "<dep>"`
/// value of an inline-table rename (`alias = { package = "dep" }`).
fn dependency_line_references_dep(line: &str, dep: &str) -> bool {
    if let Some((key, _value)) = line.split_once('=') {
        let key = key.trim().trim_matches('"').trim_matches('\'').trim();
        if key == dep || key.starts_with(&format!("{dep}.")) {
            return true;
        }
    }
    // Inline-table rename: compact away spaces/quotes, then look for
    // `package=<dep>` followed by a non-name boundary (so a longer crate
    // name merely starting with `dep` does not match).
    let compact: String = line
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'')
        .collect();
    let needle = format!("package={dep}");
    let mut search_from = 0;
    while let Some(found) = compact[search_from..].find(&needle) {
        let at = search_from + found;
        let after = compact[at + needle.len()..].chars().next();
        if after.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
            return true;
        }
        search_from = at + needle.len();
    }
    false
}

/// Whether a concatenated dependency section (see
/// [`dependencies_section`]) references crate `dep` on any line.
fn section_references_dep(deps_section: &str, dep: &str) -> bool {
    deps_section
        .lines()
        .any(|line| dependency_line_references_dep(line, dep))
}

/// Concatenates every dependency table of a `Cargo.toml` (see
/// [`is_dependency_section`]) so callers apply one forbidden-dependency
/// check to normal, dev, build, and target-scoped edges alike.
fn dependencies_section(cargo_toml: &str) -> String {
    let mut section = String::new();
    let mut inside = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = is_dependency_section(&normalize_header(trimmed));
            continue;
        }
        if inside {
            section.push_str(line);
            section.push('\n');
        }
    }
    section
}

/// Whether a member crate's dependency table inherits `dep` from the
/// workspace table (`dep = { workspace = true }`, or the dotted
/// `dep.workspace = true` spelling).
fn member_inherits_dep(deps_section: &str, dep: &str) -> bool {
    deps_section.lines().any(|line| {
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim().trim_matches('"').trim_matches('\'').trim();
        (key == dep && value.contains("workspace"))
            || (key.starts_with(&format!("{dep}.")) && value.trim().starts_with("true"))
    })
}

/// Whether `member_toml` pulls in banned crate `dep`, directly or by
/// inheriting it from the root `[workspace.dependencies]` table in
/// `workspace_toml`. A banned entry in the workspace table alone does
/// not condemn a member that never inherits it.
fn crate_depends_on_banned_dep(member_toml: &str, workspace_toml: &str, dep: &str) -> bool {
    let deps = dependencies_section(member_toml);
    if section_references_dep(&deps, dep) {
        return true;
    }
    let workspace_deps = dependencies_section(workspace_toml);
    section_references_dep(&workspace_deps, dep) && member_inherits_dep(&deps, dep)
}

/// The `name` of a member manifest's `[package]` table: the workspace
/// identity the dependency table is keyed by.
fn package_name(cargo_toml: &str) -> Option<String> {
    let mut in_package = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = normalize_header(trimmed) == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() == "name" {
            return Some(value.trim().trim_matches('"').trim_matches('\'').to_owned());
        }
    }
    None
}

/// One string-array key (`members`, `exclude`, ...) from the root
/// `[workspace]` table, in both the one-line and multi-line spellings
/// (comments and trailing commas dropped).
fn workspace_array(workspace_toml: &str, key: &str) -> Vec<String> {
    let mut entries = Vec::new();
    let mut in_workspace = false;
    let mut collecting = false;
    let mut array = String::new();
    for line in workspace_toml.lines() {
        let trimmed = line.trim();
        if collecting {
            array.push_str(trimmed.split('#').next().unwrap_or(""));
        } else {
            if trimmed.starts_with('[') {
                in_workspace = normalize_header(trimmed) == "[workspace]";
                continue;
            }
            if !in_workspace {
                continue;
            }
            let code = trimmed.split('#').next().unwrap_or("").trim();
            let Some((lhs, rhs)) = code.split_once('=') else {
                continue;
            };
            if lhs.trim() != key {
                continue;
            }
            array.push_str(rhs);
            collecting = true;
        }
        if let Some(end) = array.find(']') {
            let list = array[..end].trim_start_matches(|c: char| c == '[' || c.is_whitespace());
            for piece in list.split(',') {
                let piece = piece.trim().trim_matches('"').trim_matches('\'');
                if !piece.is_empty() {
                    entries.push(piece.to_owned());
                }
            }
            break;
        }
    }
    entries
}

/// Workspace member directories from the root `[workspace]` `members`
/// array.
fn workspace_members(workspace_toml: &str) -> Vec<String> {
    workspace_array(workspace_toml, "members")
}

/// Workspace excluded paths from the root `[workspace]` `exclude` array.
fn workspace_exclude(workspace_toml: &str) -> Vec<String> {
    workspace_array(workspace_toml, "exclude")
}

/// Compares a workspace's real internal dependency edges against the
/// exhaustive [`crate_dependencies_point_downwards`] table. Each violation
/// is one human-readable line; an empty result means every real edge is
/// declared and every declared edge is real.
fn dependency_table_violations(
    manifests: &[(String, String)],
    workspace_toml: &str,
    allowed: &[(&str, &[&str])],
) -> Vec<String> {
    let mut violations = Vec::new();
    let names: Vec<&str> = manifests.iter().map(|(name, _)| name.as_str()).collect();
    // Exactly one table entry per crate: a new crate cannot land with no
    // declared edges, and a removed crate cannot leave a stale entry.
    for name in &names {
        if !allowed.iter().any(|(entry, _)| entry == name) {
            violations.push(format!(
                "{name}: no ALLOWED entry (declare the new crate's edges)"
            ));
        }
    }
    for (entry, _) in allowed {
        if !names.contains(entry) {
            violations.push(format!(
                "{entry}: stale ALLOWED entry (no such workspace crate)"
            ));
        }
    }
    for (name, cargo_toml) in manifests {
        for dep in &names {
            if *dep == name.as_str() {
                continue;
            }
            let depends = crate_depends_on_banned_dep(cargo_toml, workspace_toml, dep);
            let declared = allowed
                .iter()
                .any(|(entry, deps)| *entry == name.as_str() && deps.contains(dep));
            match (depends, declared) {
                (true, false) => violations.push(format!(
                    "{name} -> {dep}: internal dependency missing from ALLOWED"
                )),
                (false, true) => violations.push(format!(
                    "{name} -> {dep}: stale ALLOWED entry (dependency gone)"
                )),
                _ => {}
            }
        }
    }
    violations
}

#[test]
fn crate_dependencies_point_downwards() {
    let root = workspace_root();
    // One entry per workspace crate: the internal crates it may depend on,
    // whether direct, dev, build or target-scoped (ADR 0001). Every edge is
    // a deliberate decision: an unlisted edge fails, and a listed edge that
    // disappears fails until its entry is deleted. The testkit entries are
    // [dev-dependencies]-only edges (test fixtures), never linked into the
    // shipped crate; guest-agent's other entries are dev-only too.
    const ALLOWED: &[(&str, &[&str])] = &[
        // Contracts sit at the bottom; testkit is a dev-only fixture crate.
        ("reims-core", &["reims-testkit"]),
        // Sans-I/O stream logic: standalone leaf by design.
        ("reims-stream", &[]),
        // Host APIs sit on core and the pure stream crate; testkit is dev-only.
        (
            "reims-platform",
            &["reims-core", "reims-stream", "reims-testkit"],
        ),
        // Leaf helper binary: no workspace crate at all.
        ("reims-clip-tool", &[]),
        // Engine releases sit on core contracts; testkit is dev-only.
        ("reims-engine-mgr", &["reims-core", "reims-testkit"]),
        // Vulkan layer selector: standalone by design.
        ("vk-gpu-select", &[]),
        // Loopback guest portal sits on core and the stream wire DTOs; testkit is dev-only.
        (
            "reims-guest-bridge",
            &["reims-core", "reims-stream", "reims-testkit"],
        ),
        // Guest endpoint: core, the host-side bridge and testkit appear
        // only in [dev-dependencies] (integration fixtures over the wire).
        (
            "reims-guest-agent",
            &["reims-core", "reims-guest-bridge", "reims-testkit"],
        ),
        // The launcher composes every host crate it drives; testkit is
        // dev-only.
        (
            "reims-studio",
            &[
                "reims-core",
                "reims-platform",
                "reims-engine-mgr",
                "reims-guest-bridge",
                "reims-packetbridge",
                "reims-stream",
                "reims-testkit",
            ],
        ),
        // Shared test fixtures: core contracts only.
        ("reims-testkit", &["reims-core"]),
        // User-space Ethernet bridge sits on core.
        ("reims-packetbridge", &["reims-core"]),
        // Dev-only task runner (publish = false): no workspace crate.
        ("xtask", &[]),
    ];
    let workspace_toml = read(&root.join("Cargo.toml"));
    let manifests: Vec<(String, String)> = workspace_members(&workspace_toml)
        .into_iter()
        .map(|dir| {
            let text = read(&root.join(&dir).join("Cargo.toml"));
            let name = package_name(&text)
                .unwrap_or_else(|| panic!("{dir}/Cargo.toml has no [package] name"));
            (name, text)
        })
        .collect();
    assert!(
        !manifests.is_empty(),
        "no workspace members parsed from the root Cargo.toml"
    );
    let violations = dependency_table_violations(&manifests, &workspace_toml, ALLOWED);
    assert!(
        violations.is_empty(),
        "workspace dependency edges disagree with the ADR 0001 table:\n{}",
        violations.join("\n")
    );
    // The Vulkan layer selector depends on nothing in the workspace.
    let vk = dependencies_section(&read(&root.join("crates/vk-gpu-select/Cargo.toml")));
    assert!(
        !vk.contains("reims-"),
        "vk-gpu-select must stay dependency-free:\n{vk}"
    );
}

#[test]
fn dependency_table_reports_undeclared_and_stale_edges() {
    // Synthetic manifests: the table logic is pure, so it can be pinned
    // without touching the real workspace.
    let manifests = vec![
        (
            "reims-core".to_owned(),
            "[package]\nname = \"reims-core\"\n".to_owned(),
        ),
        (
            "reims-app".to_owned(),
            "[package]\nname = \"reims-app\"\n\
             [dependencies]\nreims-core = { path = \"../core\" }\n"
                .to_owned(),
        ),
    ];
    let workspace = "[workspace]\nmembers = [\"crates/core\", \"crates/app\"]\n";
    let matching: &[(&str, &[&str])] = &[("reims-core", &[]), ("reims-app", &["reims-core"])];
    assert_eq!(
        dependency_table_violations(&manifests, workspace, matching),
        Vec::<String>::new()
    );
    // An edge missing from the table names both crates.
    let missing: &[(&str, &[&str])] = &[("reims-core", &[]), ("reims-app", &[])];
    let violations = dependency_table_violations(&manifests, workspace, missing);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(
        violations[0].contains("reims-app") && violations[0].contains("reims-core"),
        "{violations:?}"
    );
    // An entry whose edge disappeared is stale.
    let stale: &[(&str, &[&str])] = &[
        ("reims-core", &["reims-app"]),
        ("reims-app", &["reims-core"]),
    ];
    let violations = dependency_table_violations(&manifests, workspace, stale);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("stale"), "{violations:?}");
    // A crate without any table entry is reported.
    let absent: &[(&str, &[&str])] = &[("reims-core", &[])];
    let violations = dependency_table_violations(&manifests, workspace, absent);
    assert!(
        violations
            .iter()
            .any(|line| line.contains("reims-app") && line.contains("no ALLOWED entry")),
        "{violations:?}"
    );
    // Inheritance from [workspace.dependencies] is an edge too.
    let inheriting = vec![
        (
            "reims-core".to_owned(),
            "[package]\nname = \"reims-core\"\n".to_owned(),
        ),
        (
            "reims-app".to_owned(),
            "[package]\nname = \"reims-app\"\n\
             [dependencies]\nreims-core = { workspace = true }\n"
                .to_owned(),
        ),
    ];
    let workspace = "[workspace]\nmembers = []\n\
        [workspace.dependencies]\nreims-core = { path = \"../core\" }\n";
    assert_eq!(
        dependency_table_violations(&inheriting, workspace, matching),
        Vec::<String>::new()
    );
}

#[test]
fn workspace_manifest_parsers_read_members_and_package_names() {
    assert_eq!(
        workspace_members(
            "[workspace]\nmembers = [\"crates/core\", \"crates/app\"]\nresolver = \"3\"\n"
        ),
        vec!["crates/core", "crates/app"]
    );
    assert_eq!(
        workspace_members(
            "[workspace]\nmembers = [\n  \"crates/core\", # contracts\n  \"crates/app\",\n]\n"
        ),
        vec!["crates/core", "crates/app"]
    );
    assert_eq!(
        package_name("[package]\nname = \"reims-core\"\nversion = \"0.6.2\"\n"),
        Some("reims-core".to_owned())
    );
    assert_eq!(package_name("[package]\nversion = \"0.6.2\"\n"), None);
}

#[test]
fn dependency_section_covers_dev_build_and_target_tables() {
    let toml = r#"
[dependencies]
serde = "1"
[target.'cfg(windows)'.dependencies]
tokio = "1"
[dev-dependencies]
tempfile = "3"
[target.'cfg(windows)'.dev-dependencies]
anyhow = "1"
[target.'cfg(windows)'.build-dependencies]
embed-resource = "3"
[lints]
workspace = true
"#;
    let deps = dependencies_section(toml);
    for dep in ["serde", "tokio", "tempfile", "anyhow", "embed-resource"] {
        assert!(deps.contains(dep), "{dep} missing from:\n{deps}");
    }
    assert!(
        !deps.contains("workspace"),
        "non-dependency tables leaked in:\n{deps}"
    );
}

#[test]
fn dependency_parser_catches_quoted_keys_and_package_renames() {
    // Quoted keys (double or single, padded with spaces) are the same dep.
    let quoted = dependencies_section("[dependencies]\n \"tokio\" = \"1\"\n'iced' = \"1\"\n");
    assert!(section_references_dep(&quoted, "tokio"), "{quoted}");
    assert!(section_references_dep(&quoted, "iced"), "{quoted}");
    // Inline-table rename: the package value is the real crate.
    let renamed = dependencies_section("[dependencies]\nalias = { package = \"iced\" }\n");
    assert!(section_references_dep(&renamed, "iced"), "{renamed}");
    // A longer crate name merely starting with the banned name is not it.
    let longer = "[dependencies]\nfoo = { package = \"icedtea\" }\n";
    assert!(!section_references_dep(
        &dependencies_section(longer),
        "iced"
    ));
}

#[test]
fn dependency_parser_catches_trailing_comment_headers_and_workspace_deps() {
    // A trailing comment after `]` must not hide the section.
    let commented = dependencies_section("[dependencies] # pinned for tests\ntokio = \"1\"\n");
    assert!(section_references_dep(&commented, "tokio"), "{commented}");
    // [workspace.dependencies] edges are scanned too.
    let workspace = dependencies_section(
        "[workspace.dependencies]\ntokio = \"1\"\n[workspace]\nmembers = []\n",
    );
    assert!(section_references_dep(&workspace, "tokio"), "{workspace}");
}

#[test]
fn dependency_parser_catches_spaced_target_headers() {
    let spaced = dependencies_section(
        "[ target . 'cfg(windows)' . dependencies ]\ntokio = \"1\"\n[package]\nname = \"x\"\n",
    );
    assert!(section_references_dep(&spaced, "tokio"), "{spaced}");
}

#[test]
fn workspace_table_banned_dep_is_caught_for_an_inheriting_member() {
    let workspace = "[workspace]\nmembers = [\"crates/core\"]\n\
        [workspace.dependencies]\ntokio = \"1\"\nserde = \"1\"\n";
    // Inheriting the banned crate from the workspace table counts.
    let inheriting = "[dependencies]\ntokio = { workspace = true }\n";
    assert!(crate_depends_on_banned_dep(inheriting, workspace, "tokio"));
    let dotted = "[dependencies]\ntokio.workspace = true\n";
    assert!(crate_depends_on_banned_dep(dotted, workspace, "tokio"));
    // A member that never inherits it (or pins its own unrelated dep)
    // is not condemned by the workspace table alone.
    let unrelated = "[dependencies]\nserde = { workspace = true }\n";
    assert!(!crate_depends_on_banned_dep(unrelated, workspace, "tokio"));
    let own = "[dependencies]\nserde = \"1\"\n";
    assert!(!crate_depends_on_banned_dep(own, workspace, "tokio"));
    // And a direct member edge still counts with no workspace table.
    let direct = "[dependencies]\ntokio = \"1\"\n";
    assert!(crate_depends_on_banned_dep(
        direct,
        "[workspace]\n",
        "tokio"
    ));
}

#[test]
fn print_needles_cover_every_spelling() {
    for line in [
        "println!(\"x\")",
        "eprintln!(\"x\")",
        "print!(\"x\")",
        "eprint!(\"x\")",
        "dbg!(x)",
    ] {
        assert!(line_prints(line), "{line} must trip the print ratchet");
    }
    assert!(!line_prints("let printer = 1;"));
    assert!(!line_prints("return Ok(());"));
}

#[test]
fn source_files_stay_reviewable() {
    let root = workspace_root();
    const MAX_LINES: usize = 2400;
    let mut bad = Vec::new();
    for path in src_files(&root) {
        let lines = read(&path).lines().count();
        if lines > MAX_LINES {
            bad.push(format!("{} ({lines} lines)", relative(&root, &path)));
        }
    }
    assert!(
        bad.is_empty(),
        "source files over {MAX_LINES} lines (split the module):\n{}",
        bad.join("\n")
    );
}

/// Legacy notice/toast construction spellings: the `Notice` text
/// constructors, direct `NoticeText` text construction, and the string-typed
/// toast store entry points (their `description`/`label` parameters store
/// finished text). A typed site uses `Notice::key`/`key_args` or
/// `NoticeText::key`/`key_args` and is not counted.
const LEGACY_NOTICE_NEEDLES: &[&str] = &[
    "Notice::info(",
    "Notice::success(",
    "Notice::warning(",
    "Notice::error(",
    "Notice::with_tone(",
    "NoticeText::legacy",
    "NoticeText::Text(",
    "Toast::new(id,",
    "toast.description(",
    ".toasts.push(",
    ".toasts.push_with_action(",
    ".toasts.busy(",
    ".toasts.retitle(",
    ".toasts.describe(",
];

/// Number of legacy construction sites in one source text (callers strip
/// inline tests first).
fn legacy_notice_sites(text: &str) -> usize {
    LEGACY_NOTICE_NEEDLES
        .iter()
        .map(|needle| text.matches(needle).count())
        .sum()
}

/// Per-file count-ratchet violations of `files` against `baseline`:
///
/// * a file off the table with any legacy site is new debt;
/// * a listed file above its count grew;
/// * a listed file below its count must have its entry lowered in the same
///   change (the table is exact, so it only ever shrinks);
/// * a listed file that no longer exists is stale.
fn legacy_notice_violations(files: &[(String, String)], baseline: &[(&str, usize)]) -> Vec<String> {
    let mut violations = Vec::new();
    let mut needed: Vec<&str> = Vec::new();
    for (rel, text) in files {
        let count = legacy_notice_sites(text);
        match baseline.iter().find(|(entry, _)| entry == rel) {
            Some((entry, cap)) => {
                needed.push(entry);
                if count > *cap {
                    violations.push(format!(
                        "{entry}: {count} legacy sites (baseline {cap}): migrate the new \
                         site to Notice::key/key_args, never raise the entry"
                    ));
                } else if count < *cap {
                    violations.push(format!(
                        "{entry}: {count} legacy sites (baseline {cap}): lower the entry \
                         to the new count"
                    ));
                }
            }
            None if count > 0 => violations.push(format!(
                "{rel}: {count} legacy sites (new file): use Notice::key/key_args or \
                 NoticeText::key/key_args"
            )),
            None => {}
        }
    }
    for (entry, _) in baseline {
        if !needed.contains(entry) {
            violations.push(format!("{entry}: stale entry (no such file)"));
        }
    }
    violations
}

#[test]
fn legacy_notice_sites_stay_on_a_count_ratchet() {
    let root = workspace_root();
    // Every entry is exact: the file may not grow, and shrinking it requires
    // lowering the entry in the same change. Migrate a file to keyed
    // notices/toasts and delete or lower its entry; an entry is never raised.
    //
    // `vm.rs`, `doctor.rs` and `diagnose/mod.rs` store English detail
    // (`AppError` text, ctl output) in legacy notices: they are debt on this
    // table, not clean (see `error.rs` and `docs/I18N.md`).
    const BASELINE: &[(&str, usize)] = &[
        ("crates/app/src/actions/update.rs", 2),
        ("crates/app/src/actions/update/autoinstall.rs", 13),
        ("crates/app/src/actions/update/bridge/clipboard.rs", 4),
        ("crates/app/src/actions/update/bridge/frontmost.rs", 10),
        ("crates/app/src/actions/update/bridge/guest.rs", 3),
        ("crates/app/src/actions/update/catalog.rs", 11),
        ("crates/app/src/actions/update/datamigrate.rs", 7),
        ("crates/app/src/actions/update/doctor.rs", 12),
        ("crates/app/src/actions/update/engine_update.rs", 4),
        ("crates/app/src/actions/update/form/mod.rs", 1),
        ("crates/app/src/actions/update/form/network.rs", 2),
        ("crates/app/src/actions/update/form/settings.rs", 3),
        ("crates/app/src/actions/update/install.rs", 15),
        ("crates/app/src/actions/update/shell/setup.rs", 3),
        ("crates/app/src/actions/update/snapshots.rs", 22),
        ("crates/app/src/actions/update/tick/jobs.rs", 3),
        ("crates/app/src/actions/update/vm.rs", 36),
        ("crates/app/src/actions/update/vms/mod.rs", 25),
        ("crates/app/src/boot/mod.rs", 4),
        ("crates/app/src/diagnose/mod.rs", 9),
        ("crates/app/src/installer.rs", 2),
        ("crates/app/src/state/mod.rs", 1),
        ("crates/app/src/ui/notice.rs", 1),
        ("crates/app/src/ui/toast.rs", 6),
        ("crates/app/src/vm/lifecycle.rs", 3),
    ];
    let mut files = Vec::new();
    for path in src_files(&root) {
        let rel = relative(&root, &path);
        // Test-only modules are fixtures, not producers; inline
        // `#[cfg(test)]` regions are stripped from the rest.
        if rel.contains("/flow_tests/")
            || rel.ends_with("tests.rs")
            || rel.ends_with("test_support.rs")
        {
            continue;
        }
        files.push((rel, strip_cfg_test_regions(&read(&path))));
    }
    let violations = legacy_notice_violations(&files, BASELINE);
    assert!(
        violations.is_empty(),
        "legacy notice/toast construction moved off its shrink-only baseline:\n{}",
        violations.join("\n")
    );
}

#[test]
fn legacy_notice_count_ratchet_reports_growth_and_new_files() {
    let baseline: &[(&str, usize)] = &[("a.rs", 2)];
    let files = |entries: &[(&str, &str)]| -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(rel, text)| ((*rel).to_owned(), (*text).to_owned()))
            .collect()
    };
    // Exactly at the baseline is clean.
    assert!(
        legacy_notice_violations(
            &files(&[("a.rs", "Notice::info(x);\nNotice::error(y);")]),
            baseline
        )
        .is_empty()
    );
    // One more legacy site in an allowlisted file fails.
    let grew = legacy_notice_violations(
        &files(&[(
            "a.rs",
            "Notice::info(x);\nNotice::error(y);\nNotice::warning(z);",
        )]),
        baseline,
    );
    assert_eq!(grew.len(), 1, "{grew:?}");
    assert!(
        grew[0].contains("a.rs") && grew[0].contains("3"),
        "{grew:?}"
    );
    // A legacy site in a new file fails even though no baseline entry grew.
    let new_file = legacy_notice_violations(
        &files(&[
            ("a.rs", "Notice::info(x);\nNotice::error(y);"),
            ("b.rs", "studio.toasts.push(title, None, kind);"),
        ]),
        baseline,
    );
    assert_eq!(new_file.len(), 1, "{new_file:?}");
    assert!(new_file[0].contains("b.rs"), "{new_file:?}");
    // A migrated site must lower the entry in the same change.
    let shrank = legacy_notice_violations(&files(&[("a.rs", "Notice::info(x);")]), baseline);
    assert_eq!(shrank.len(), 1, "{shrank:?}");
    assert!(shrank[0].contains("lower the entry"), "{shrank:?}");
    // An entry for a deleted file is stale.
    let stale = legacy_notice_violations(&files(&[]), baseline);
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(stale[0].contains("stale"), "{stale:?}");
}

/// `(production lines, total lines)` for one source text: production is
/// what remains after [`strip_cfg_test_regions`] removes every inline
/// `#[cfg(test)]` region, and the inline-test share is the difference.
/// A test-only sibling file (`mod tests` in its own file behind
/// `#[cfg(test)]` in the parent) has no inline region to strip, so its
/// whole body counts as production here — such files are allowlisted
/// explicitly below, with that reason, like the test-only spawn/print
/// entries above.
fn prod_and_total_lines(text: &str) -> (usize, usize) {
    let total = text.lines().count();
    let prod = strip_cfg_test_regions(text).lines().count();
    (prod, total)
}

#[test]
fn production_lines_stay_reviewable() {
    let root = workspace_root();
    const MAX_PROD_LINES: usize = 1000;
    // Files already over the budget when this ratchet landed (measured
    // by stripping inline #[cfg(test)] regions; prod counts at landing
    // in braces). Each entry is a debt to split, not headroom to grow
    // into: shrink an entry's file below the budget and delete the
    // entry in the same change.
    const ALLOWLIST: &[(&str, usize)] = &[
        // Non-app production debt (core/platform/guest crates). The cap is
        // the file's size when it was allowlisted (or last re-measured):
        // the entry is a ratchet, so the file may shrink and lose the
        // entry, but never grow past its cap. Re-measured 2026-12-17 after
        // the second analysis wave; the handful of raised caps are real
        // code growth from that wave (bounded runner, DAV path hardening,
        // proptest suite, new guards), not formatting.
        // bridge.rs 1658 -> 1686 (2026-12-19): the P0 memory fix caps the
        // upload-response accumulation and parses the body in place; the
        // growth is production code the ratchet cannot split into tests.
        // vm.rs 2253 -> 2260 (2026-12-21): gcd's Euclid loop carries its
        // remainder-shrinks invariant as an assertion, so a mutation that
        // stops the decrease fails fast instead of hanging the suite.
        // vm.rs 2260 -> 2299 (2026-12-22): raw-disk path whitespace, the DoH
        // endpoint, auto-resolution clamping, SMBIOS identity and MAC
        // parser agreement validate stored values before they reach QEMU.
        ("crates/core/src/contracts/vm.rs", 2299),
        // share.rs 2041 -> 2141 (2026-12-22): the mount-listing TTL cache,
        // the owner-only credential file and restore-on-failure move_replace.
        // share.rs 2141 -> 2232 (2026-12-22): the single-flight TtlCache, the
        // crash-recovery markers for move_replace and the spawn_blocking
        // report seam.
        ("crates/guest-agent/src/agent/share.rs", 2232),
        ("crates/guest-agent/src/bridge.rs", 1686),
        // preflight.rs 1367 -> 1375 (2026-12-22): the host-free contract
        // note and the single-instance state docs.
        ("crates/platform/src/preflight.rs", 1375),
        ("crates/packetbridge/src/lib.rs", 1410),
        ("crates/packetbridge/src/tap_windows.rs", 1309),
        ("crates/guest-bridge/src/dav.rs", 1263),
        ("crates/platform/src/clipboard.rs", 1272),
        // agent/mod.rs 1044 -> 1141 (2026-12-22): the off-runtime network
        // probe seam and its render split.
        ("crates/guest-agent/src/agent/mod.rs", 1141),
        // Test-only sibling files: behind #[cfg(test)] in the parent,
        // so stripping cannot see their test regions and the whole
        // file counts as production (the flow_tests/engine.rs spawn
        // precedent). Their size is bounded by the 2400-line backstop.
        // update/tests.rs cap rose 2184 -> 2212 with the release-channel
        // persistence and stale-result tests; cli_cmd/tests.rs 1477 -> 1583
        // and mcp/tests.rs 1952 -> 1955 with the typed per-command options;
        // mcp/tests.rs 1955 -> 2021 with the bounded-stdin, panic-safe job
        // registry and private screenshot temp-dir tests.
        ("crates/app/src/actions/update/tests.rs", 2212),
        ("crates/app/src/actions/ctl/tests.rs", 2104),
        // actions/ctl/mod.rs (2026-12-22): the NVRAM preservation guard and
        // the timeout reconciliation pushed it past 1000 lines; splitting
        // the registration flow out is recorded debt.
        ("crates/app/src/actions/ctl/mod.rs", 1029),
        // catalog/tests.rs is a test-only sibling counted whole (see the
        // note above): 1042 -> 1089 with the manifest-identity cleanup tests.
        ("crates/app/src/catalog/tests.rs", 1089),
        ("crates/app/src/mcp/tests.rs", 2021),
        // vm/network.rs (2026-12-22): the generation/ownership registry,
        // op-lock handling, platform TAP exclusivity and their docs now
        // exceed 1000 lines. Splitting the registry out is recorded debt.
        // 1046 -> 1064: the token-checked close on the superseded-install
        // path and the bounded close wait.
        ("crates/app/src/vm/network.rs", 1064),
        ("crates/app/src/cli_cmd/tests.rs", 1583),
        ("crates/app/src/flow_tests/setup.rs", 1379),
        ("crates/app/src/http/tests.rs", 1328),
        // clipboard_sync.rs (2026-12-22): the streaming typed-body encoder
        // (exact Content-Length, no intermediate Value) and the concurrency
        // semaphore pushed it past 1000 lines; splitting the encoder out is
        // recorded debt.
        ("crates/app/src/bridge/clipboard_sync.rs", 1255),
        // vm/tests.rs 1294 -> 1295 (2026-12-21): the resolution proptest is
        // ignored under Miri (isolation has no cwd for proptest's failure
        // persistence), which costs one attribute line.
        // vm/tests.rs 1295 -> 1679 (2026-12-21): the nightly mutation run
        // (50797041078) surfaced untested branches across the vm contracts;
        // the survivor-killing tests land here because the structs live in
        // vm.rs, whose own cap below is unchanged.
        // vm/tests.rs 1679 -> 1789 (2026-12-22): contract tests for the new
        // validators (MAC agreement, port collision, auto resolution,
        // SMBIOS identity, log dedup, rotation races, signature heuristic).
        ("crates/core/src/contracts/vm/tests.rs", 1789),
        ("crates/app/src/vm/tests.rs", 1115),
        ("crates/platform/src/preflight/tests.rs", 1009),
        ("crates/app/src/suspend/tests.rs", 1108),
    ];
    let mut bad = Vec::new();
    let mut grew = Vec::new();
    let mut stale = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for path in src_files(&root) {
        let rel = relative(&root, &path);
        let (prod, _total) = prod_and_total_lines(&read(&path));
        if let Some((entry, cap)) = ALLOWLIST.iter().find(|(entry, _)| *entry == rel.as_str()) {
            seen.push(*entry);
            if prod <= MAX_PROD_LINES {
                stale.push(format!("{entry} ({prod}, at or under the budget)"));
            } else if prod > *cap {
                grew.push(format!("{entry} ({prod} > cap {cap})"));
            }
        } else if prod > MAX_PROD_LINES {
            bad.push(format!("{rel} ({prod} prod lines)"));
        }
    }
    for (entry, _) in ALLOWLIST {
        if !seen.contains(entry) {
            stale.push(format!("{entry} (no such file)"));
        }
    }
    assert!(
        grew.is_empty(),
        "allowlisted files grew past their cap (split them; raising a cap \
         needs a recorded reason):\n{}",
        grew.join("\n")
    );
    assert!(
        stale.is_empty(),
        "stale production allowlist entries (delete them):\n{}",
        stale.join("\n")
    );
    assert!(
        bad.is_empty(),
        "source files over {MAX_PROD_LINES} production lines (split the module \
         or allowlist the debt here):\n{}",
        bad.join("\n")
    );
}

#[test]
fn inline_test_lines_stay_reviewable() {
    let root = workspace_root();
    const MAX_INLINE_TEST_LINES: usize = 600;
    // Files whose inline #[cfg(test)] share (total minus production)
    // already exceeds the budget when this ratchet landed (counts in
    // braces; see production_lines_stay_reviewable). cli_cmd/http/
    // bridge/suspend/diagnostics/create/input and the platform
    // preflight/clipboard/monitors/adapter files left this list as
    // their tests moved to sibling tests.rs files; disk keeps its
    // tests inline in the facade until a later extraction wave.
    // Empty: every inline test block over the budget moved to a sibling
    // tests.rs. New debt must be split, not allowlisted; entries are
    // `(path, cap)` ratchets if a real exception ever appears.
    const ALLOWLIST: &[(&str, usize)] = &[];
    let mut bad = Vec::new();
    let mut grew = Vec::new();
    let mut stale = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for path in src_files(&root) {
        let rel = relative(&root, &path);
        let (prod, total) = prod_and_total_lines(&read(&path));
        let inline_test = total - prod;
        if let Some((entry, cap)) = ALLOWLIST.iter().find(|(entry, _)| *entry == rel.as_str()) {
            seen.push(*entry);
            if inline_test <= MAX_INLINE_TEST_LINES {
                stale.push(format!("{entry} ({inline_test}, at or under the budget)"));
            } else if inline_test > *cap {
                grew.push(format!("{entry} ({inline_test} > cap {cap})"));
            }
        } else if inline_test > MAX_INLINE_TEST_LINES {
            bad.push(format!("{rel} ({inline_test} inline-test lines)"));
        }
    }
    for (entry, _) in ALLOWLIST {
        if !seen.contains(entry) {
            stale.push(format!("{entry} (no such file)"));
        }
    }
    assert!(
        grew.is_empty(),
        "inline-test debt grew past its cap:\n{}",
        grew.join("\n")
    );
    assert!(
        stale.is_empty(),
        "stale inline-test allowlist entries (delete them):\n{}",
        stale.join("\n")
    );
    assert!(
        bad.is_empty(),
        "source files over {MAX_INLINE_TEST_LINES} inline-test lines (move tests \
         to a sibling tests.rs or allowlist the debt here):\n{}",
        bad.join("\n")
    );
}

/// Net `(` minus `)` on one line, outside string literals and after a
/// `//` comment starts. Attribute spans are delimited with it, so a paren
/// inside a `reason = "…"` string cannot end the span early.
fn paren_delta(line: &str) -> i64 {
    let bytes = line.as_bytes();
    let mut delta = 0;
    let mut in_string = false;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'"' if in_string && bytes.get(index.wrapping_sub(1)) != Some(&b'\\') => {
                in_string = false;
            }
            b'"' => in_string = true,
            b'(' if !in_string => delta += 1,
            b')' if !in_string => delta -= 1,
            b'/' if !in_string && bytes.get(index + 1) == Some(&b'/') => break,
            _ => {}
        }
        index += 1;
    }
    delta
}

/// Every `#[name(...)]` (or inner `#![name(...)]`) attribute in `text`,
/// as `(1-based start line, full attribute text)`. Multi-line attributes
/// are joined until their parentheses balance.
fn attributes(text: &str, name: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        let Some(rest) = trimmed
            .strip_prefix("#[")
            .or_else(|| trimmed.strip_prefix("#!["))
            .and_then(|inner| inner.strip_prefix(name))
            .and_then(|inner| inner.strip_prefix('('))
        else {
            index += 1;
            continue;
        };
        let start = index + 1;
        let mut span = String::from(rest);
        // The opening paren was consumed by the prefix.
        let mut depth = 1 + paren_delta(rest);
        while depth > 0 && index + 1 < lines.len() {
            index += 1;
            span.push('\n');
            span.push_str(lines[index]);
            depth += paren_delta(lines[index]);
        }
        found.push((start, span));
        index += 1;
    }
    found
}

/// Whether an attribute carries a non-empty `reason = "…"`.
fn has_reason(span: &str) -> bool {
    let mut from = 0;
    while let Some(found) = span[from..].find("reason") {
        let at = from + found;
        from = at + "reason".len();
        let whole_word = span[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if !whole_word {
            continue;
        }
        let rest = span[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('"') else {
            continue;
        };
        if rest.chars().next().is_some_and(|first| first != '"') {
            return true;
        }
    }
    false
}

#[test]
fn expect_attributes_carry_a_reason() {
    let root = workspace_root();
    let mut bad = Vec::new();
    for path in src_files(&root) {
        let text = strip_cfg_test_regions(&read(&path));
        for (_, span) in attributes(&text, "expect") {
            if !has_reason(&span) {
                bad.push(format!(
                    "{}: {}",
                    relative(&root, &path),
                    span.lines().next().unwrap_or("").trim()
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "`#[expect]` without a non-empty reason (explain why the lint is expected \
         instead of suppressed):\n{}",
        bad.join("\n")
    );
}

#[test]
fn allow_attributes_stay_on_a_ratchet() {
    let root = workspace_root();
    // `#[allow]` disables a lint silently and hides when it stops being
    // needed; `#[expect]` (with a reason) is the house style. These files
    // still carry a plain allow, each a debt to convert or delete. An entry
    // must keep matching a real attribute, so converting the last one fails
    // here until the entry is removed.
    const ALLOWLIST: &[(&str, &str)] = &[
        (
            "crates/app/src/console.rs",
            "inner unsafe_code allow: attaches a console before the first stdio use",
        ),
        (
            "crates/app/src/lib.rs",
            "inner unsafe_code allow: selects the iced backend before window init",
        ),
        (
            "crates/app/src/diagnostics/mod.rs",
            "unused_imports for names consumed only by the diagnostics tests",
        ),
        (
            "crates/app/src/diagnostics/zip.rs",
            "two pinned bundle-bytes/dead_code contract allows",
        ),
        (
            "crates/app/src/disk/import.rs",
            "too_many_arguments: exactly at the lint threshold on some toolchains, so allow not expect",
        ),
        (
            "crates/app/src/provision/lifecycle.rs",
            "permissions_set_readonly_false: off-Unix only clears the read-only attribute",
        ),
        (
            "crates/app/src/host_setup/mod.rs",
            "unreachable_patterns on the future-host arm; the arm documents hosts the match does not know yet",
        ),
        (
            "crates/app/src/qimg.rs",
            "too_many_arguments: the convert worker mirrors the import/compact call sites",
        ),
        (
            "crates/app/src/tray/model.rs",
            "large_enum_variant: the menu holds eight items; the VM payload is the point",
        ),
        (
            "crates/app/src/vm/create.rs",
            "dead_code: the no-preference spelling is pinned by provision tests",
        ),
    ];
    let mut bad = Vec::new();
    let mut needed: Vec<&str> = Vec::new();
    for path in src_files(&root) {
        let rel = relative(&root, &path);
        let text = strip_cfg_test_regions(&read(&path));
        for (_, span) in attributes(&text, "allow") {
            match ALLOWLIST.iter().find(|(entry, _)| *entry == rel.as_str()) {
                Some((entry, _)) => {
                    if !needed.contains(entry) {
                        needed.push(entry);
                    }
                }
                None => bad.push(format!(
                    "{}: {}",
                    rel,
                    span.lines().next().unwrap_or("").trim()
                )),
            }
        }
    }
    let stale: Vec<&str> = ALLOWLIST
        .iter()
        .map(|(entry, _)| *entry)
        .filter(|entry| !needed.contains(entry))
        .collect();
    assert!(
        stale.is_empty(),
        "stale `#[allow]` allowlist entries (converted or removed):\n{}",
        stale.join("\n")
    );
    assert!(
        bad.is_empty(),
        "new `#[allow]` attribute (use `#[expect(..., reason = \"…\")]` or \
         allowlist the debt deliberately):\n{}",
        bad.join("\n")
    );
}

/// One `[...]` pattern of the CLI dispatch match.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CommandArm {
    path: Vec<String>,
    wildcard: bool,
}

/// Bracket groups in `text`. CLI patterns contain no brackets inside
/// strings, so plain depth counting is exact there.
fn bracket_groups(text: &str) -> Vec<&str> {
    let mut groups = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'[' => {
                if depth == 0 {
                    start = index;
                }
                depth += 1;
            }
            b']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    groups.push(&text[start..=index]);
                }
            }
            _ => {}
        }
    }
    groups
}

/// Parses one `["vm", "create", ..]` pattern.
fn parse_arm(group: &str) -> CommandArm {
    let mut arm = CommandArm {
        path: Vec::new(),
        wildcard: false,
    };
    for token in group[1..group.len() - 1].split(',') {
        let token = token.trim();
        if token == ".." {
            arm.wildcard = true;
        } else if let Some(word) = token.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            arm.path.push(word.to_owned());
        }
    }
    arm
}

/// The match patterns of the CLI dispatcher: every line of the source with
/// `=>` and a bracket group. In `cli_cmd.rs` that is exactly the dispatch
/// match (checked by the callers' expectations).
fn cli_arms(source: &str) -> Vec<CommandArm> {
    let mut arms = Vec::new();
    for line in source.lines() {
        if !line.contains("=>") || !line.contains('[') {
            continue;
        }
        let pattern = line.split("=>").next().unwrap_or("");
        for group in bracket_groups(pattern) {
            arms.push(parse_arm(group));
        }
    }
    arms
}

/// String literals on one line.
fn string_literals(line: &str) -> Vec<&str> {
    let mut literals = Vec::new();
    let mut parts = line.split('"');
    parts.next();
    while let Some(literal) = parts.next() {
        literals.push(literal);
        parts.next();
    }
    literals
}

/// The command paths of the `"commands"` array in `help_outcome`, as
/// `["vm", "create"]`-shaped word lists.
fn help_command_paths(source: &str) -> Vec<Vec<String>> {
    let mut paths = Vec::new();
    let mut inside = false;
    for line in source.lines() {
        if !inside {
            inside = line.contains("\"commands\": [");
            continue;
        }
        if line.trim_start().starts_with(']') {
            break;
        }
        for literal in string_literals(line) {
            paths.push(literal.split_whitespace().map(str::to_owned).collect());
        }
    }
    paths
}

/// Whether a dispatch arm serves the command path.
fn arm_covers(arm: &CommandArm, command: &[String]) -> bool {
    arm.path.len() <= command.len()
        && arm.path.iter().zip(command).all(|(arm, word)| arm == word)
        && (arm.wildcard || arm.path.len() == command.len())
}

#[test]
fn cli_arm_parsing_reads_patterns_and_commands() {
    let source = "[\"vm\", \"list\"] => a,\n\
                  [\"vm\", \"create\", ..] => b,\n\
                  [] | [\"help\"] => c,\n\
                  [\"compact\"] | [\"disk\", \"compact\"] => d,\n\
                  _ => e,\n";
    let arms = cli_arms(source);
    let words = |items: &[&str]| {
        items
            .iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(arms.len(), 6, "{arms:?}");
    assert!(
        arms.iter()
            .any(|arm| arm_covers(arm, &words(&["vm", "list"])))
    );
    // A wildcard arm covers extra words; an exact arm does not.
    assert!(
        arms.iter()
            .any(|arm| arm_covers(arm, &words(&["vm", "create", "name"])))
    );
    assert!(
        !arms
            .iter()
            .any(|arm| arm_covers(arm, &words(&["vm", "list", "extra"])))
    );
    // A command no arm serves is exactly what the ratchet reports.
    assert!(
        !arms
            .iter()
            .any(|arm| arm_covers(arm, &words(&["vm", "bogus"])))
    );

    let commands =
        help_command_paths("json!({ \"commands\": [\n  \"vm list\", \"update check\",\n] });");
    assert_eq!(
        commands,
        vec![words(&["vm", "list"]), words(&["update", "check"])]
    );
}

#[test]
fn cli_help_and_dispatch_agree() {
    let root = workspace_root();
    let source = strip_cfg_test_regions(&read(&root.join("crates/app/src/cli_cmd.rs")));
    let commands = help_command_paths(&source);
    assert!(!commands.is_empty(), "no commands parsed from help_outcome");
    let arms = cli_arms(&source);
    assert!(!arms.is_empty(), "no dispatch arms parsed from cli_cmd.rs");

    // Documented but not dispatched: the user would read help and get
    // "unknown command".
    let undocumented: Vec<Vec<String>> = commands
        .iter()
        .filter(|command| !arms.iter().any(|arm| arm_covers(arm, command)))
        .cloned()
        .collect();
    assert!(
        undocumented.is_empty(),
        "help lists commands the dispatcher does not serve:\n{}",
        undocumented
            .iter()
            .map(|command| command.join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    );

    // Dispatched but not listed: reachable commands stay undocumented.
    // The held-input and help-alias arms are documented in prose instead
    // of the machine list, so they are named here with that reason.
    const PROSE_ONLY: &[&str] = &["key-down", "key-up", "button-down", "button-up", "release"];
    let unlisted: Vec<String> = arms
        .iter()
        .filter(|arm| !arm.path.is_empty())
        .filter(|arm| arm.path[0] != "help" && !arm.path[0].starts_with('-'))
        .filter(|arm| !PROSE_ONLY.contains(&arm.path[0].as_str()))
        .filter(|arm| !commands.iter().any(|command| arm_covers(arm, command)))
        .map(|arm| {
            let mut words = arm.path.join(" ");
            if arm.wildcard {
                words.push_str(" ..");
            }
            words
        })
        .collect();
    assert!(
        unlisted.is_empty(),
        "dispatch serves commands missing from the help list (add them or \
         document them in prose):\n{}",
        unlisted.join("\n")
    );
}

/// Files under `yav/` that the independence guard inspects: Cargo manifests
/// plus Rust and Swift sources, skipping build output and VCS metadata.
/// Documentation such as the README is deliberately not scanned, so prose
/// about the boundary cannot trip the guard.
fn yav_boundary_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.join("yav")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let skip = path
                    .file_name()
                    .is_some_and(|name| name == "target" || name == ".git");
                if !skip {
                    stack.push(path);
                }
                continue;
            }
            let is_manifest = path.file_name().is_some_and(|name| name == "Cargo.toml");
            let is_source = path
                .extension()
                .is_some_and(|ext| ext == "rs" || ext == "swift");
            if is_manifest || is_source {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Studio-crate references that must never appear under `yav/`: crate names
/// in hyphen/snake spellings and path dependencies into the studio crates
/// directory.
const YAV_FORBIDDEN_STUDIO_REFERENCES: &[&str] = &[
    "reims_app",
    "reims-app",
    "reims_platform",
    "reims-platform",
    "reims_engine_mgr",
    "reims_engine-mgr",
    "reims-engine-mgr",
    "reims_packetbridge",
    "reims-packetbridge",
    "crates/app",
    "crates/platform",
    "crates/engine-mgr",
    "crates/packetbridge",
];

/// Every forbidden studio reference found in one boundary file's text.
fn yav_studio_reference_offenders(text: &str) -> Vec<&'static str> {
    YAV_FORBIDDEN_STUDIO_REFERENCES
        .iter()
        .copied()
        .filter(|needle| text.contains(needle))
        .collect()
}

/// Whether a dependency-table line targets a `yav` / `yav-*` package, either
/// as a normal key, a renamed `package = "yav-…"` value, or a path through
/// the nested `yav/` directory.
fn dependency_line_targets_yav(line: &str) -> bool {
    let code = line.split('#').next().unwrap_or("").trim();
    if code.is_empty() {
        return false;
    }
    let Some((key, value)) = code.split_once('=') else {
        return false;
    };
    let key = key.trim().trim_matches('"').trim_matches('\'').trim();
    if key == "yav" || key.starts_with("yav-") || key.starts_with("yav_") {
        return true;
    }
    let compact: String = value
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'')
        .collect();
    if compact.contains("yav-") || compact.contains("yav_") {
        return true;
    }
    compact
        .split(['/', '\\', ',', '{', '}', '='])
        .any(|segment| segment == "yav")
}

/// Whether a dependency subtable header names a `yav-*` package, e.g.
/// `[dependencies.yav-proto]` or
/// `[target.'cfg(unix)'.dev-dependencies.yav-proto]`.
fn dependency_header_targets_yav(header: &str) -> bool {
    let normalized = normalize_header(header);
    let is_dependency_subtable = normalized.starts_with("[dependencies.")
        || normalized.starts_with("[dev-dependencies.")
        || normalized.starts_with("[build-dependencies.")
        || (normalized.starts_with("[target.")
            && (normalized.contains(".dependencies.")
                || normalized.contains(".dev-dependencies.")
                || normalized.contains(".build-dependencies.")));
    if !is_dependency_subtable {
        return false;
    }
    let inner = normalized.trim_start_matches('[').trim_end_matches(']');
    inner
        .split('.')
        .skip_while(|segment| !segment.ends_with("dependencies"))
        .skip(1)
        .any(|segment| {
            let name = segment.trim_matches(['\'', '"']);
            name == "yav" || name.starts_with("yav-")
        })
}

/// Whether a Cargo manifest carries any dependency edge targeting `yav` or
/// a `yav-*` package: dependency-table lines or dependency subtables.
fn manifest_depends_on_yav(cargo_toml: &str) -> bool {
    dependencies_section(cargo_toml)
        .lines()
        .any(dependency_line_targets_yav)
        || cargo_toml
            .lines()
            .any(|line| dependency_header_targets_yav(line.trim()))
}

#[test]
fn yav_workspace_stays_independent_of_studio_crates() {
    let root = workspace_root();
    let files = yav_boundary_files(&root);
    assert!(
        !files.is_empty(),
        "no yav/ manifests or sources found; the independence guard needs the workspace"
    );
    assert!(
        files
            .iter()
            .any(|path| path.file_name().is_some_and(|name| name == "Cargo.toml")),
        "no yav/ Cargo.toml manifest found"
    );
    assert!(
        files
            .iter()
            .any(|path| path.extension().is_some_and(|ext| ext == "rs")),
        "no yav/ Rust source found"
    );
    let mut bad = Vec::new();
    for path in &files {
        let text = read(path);
        for needle in yav_studio_reference_offenders(&text) {
            bad.push(format!("{}: {needle}", relative(&root, path)));
        }
    }
    assert!(
        bad.is_empty(),
        "yav/ references a studio crate or path (the yav workspace must stay independent):\n{}",
        bad.join("\n")
    );
}

#[test]
fn yav_reference_guard_catches_studio_imports_and_manifests() {
    for offending in [
        "use reims_app::state;",
        "use reims_app::runtime::Runner;",
        "use reims_platform::cpu;",
        "reims-app = { path = \"../app\" }",
        "reims_platform = { path = \"../platform\" }",
        "reims-engine-mgr = \"0.6\"",
        "reims_engine_mgr = \"0.6\"",
        "reims_packetbridge = \"0.6\"",
        "reims-packetbridge = { path = \"../packetbridge\" }",
        "path = \"../../crates/app\"",
        "path = \"../../crates/platform\"",
        "path = \"../../crates/engine-mgr\"",
        "path = \"../../crates/packetbridge\"",
    ] {
        assert!(
            !yav_studio_reference_offenders(offending).is_empty(),
            "guard missed synthetic offending text: {offending}"
        );
    }
    for clean in [
        "name = \"yav-proto\"",
        "repository = \"https://github.com/Fellmonkey/reims-studio\"",
        "use yav_proto::Envelope;",
        "serde = { version = \"1.0.230\", features = [\"derive\"] }",
    ] {
        assert!(
            yav_studio_reference_offenders(clean).is_empty(),
            "guard false-positive on clean text: {clean}"
        );
    }
    // Dependency lines: direct key, renamed package, workspace inheritance
    // and a path through yav/ are all edges.
    for offending in [
        "yav-proto = { path = \"../../yav/crates/proto\" }",
        "proto = { package = \"yav-proto\", path = \"../../yav/crates/proto\" }",
        "yav-proto.workspace = true",
        "proto = { path = \"../yav/crates/proto\" }",
    ] {
        assert!(
            dependency_line_targets_yav(offending),
            "dependency parser missed synthetic yav edge: {offending}"
        );
    }
    for untainted in [
        "serde = { version = \"1.0.230\", features = [\"derive\"] }",
        "serde_json = \"1.0.157\"",
        "proto = { path = \"../proto\" }",
        "# yav-proto is documented in the README",
    ] {
        assert!(
            !dependency_line_targets_yav(untainted),
            "dependency parser false-positive: {untainted}"
        );
    }
    // `[dependencies.yav-proto]` subtables and target-scoped spellings.
    assert!(manifest_depends_on_yav(
        "[package]\nname = \"studio\"\n[dependencies.yav-proto]\npath = \"../../yav/crates/proto\"\n"
    ));
    assert!(manifest_depends_on_yav(
        "[target.'cfg(unix)'.dev-dependencies.yav-proto]\npath = \"../../yav/crates/proto\"\n"
    ));
    assert!(!manifest_depends_on_yav(
        "[package]\nname = \"reims-core\"\n[dependencies]\nserde = \"1\"\n"
    ));
    // Exclude parsing mirrors members parsing for the root boundary.
    assert_eq!(
        workspace_exclude("[workspace]\nmembers = [\"crates/core\"]\nexclude = [\"yav\"]\n"),
        vec!["yav"]
    );
    assert_eq!(
        workspace_exclude("[workspace]\nexclude = [\n  \"yav\", # independent\n]\n"),
        vec!["yav"]
    );
    assert!(workspace_exclude("[workspace]\nmembers = [\"crates/core\"]\n").is_empty());
}

#[test]
fn root_workspace_excludes_yav_and_members_do_not_depend_on_yav() {
    let root = workspace_root();
    let workspace_toml = read(&root.join("Cargo.toml"));
    let members = workspace_members(&workspace_toml);
    assert!(
        !members.is_empty(),
        "no workspace members parsed from the root Cargo.toml"
    );
    for member in &members {
        assert!(
            member != "yav" && !member.starts_with("yav/") && !member.starts_with("yav\\"),
            "root workspace members must not include yav: {member}"
        );
    }
    let exclude = workspace_exclude(&workspace_toml);
    assert!(
        exclude
            .iter()
            .any(|entry| entry.trim_end_matches(['/', '\\']) == "yav"),
        "root workspace exclude must contain yav: {exclude:?}"
    );
    assert!(
        !manifest_depends_on_yav(&workspace_toml),
        "root Cargo.toml declares a yav dependency edge"
    );
    let mut bad = Vec::new();
    for dir in &members {
        let manifest_rel = format!("{dir}/Cargo.toml");
        let cargo_toml = read(&root.join(&manifest_rel));
        if manifest_depends_on_yav(&cargo_toml) {
            bad.push(manifest_rel);
        }
    }
    assert!(
        bad.is_empty(),
        "studio crates must not depend on yav packages:\n{}",
        bad.join("\n")
    );
}
