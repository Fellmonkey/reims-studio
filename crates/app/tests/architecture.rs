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
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Removes `#[cfg(test)]` regions from Rust source so test-only code
/// (fixture probes spawning processes, printing, …) does not trip the
/// production ratchets: a `#[cfg(test)]` attribute line preceding
/// `mod tests` skips from the `mod tests` line until its matching
/// closing brace, and an item-level `#[cfg(test)]` (a `fn`, possibly
/// with the item starting on the attribute line) skips that one item
/// the same way.
///
/// Per-line brace deltas for `text`, counting only braces in code:
/// line/block comments (nested), normal and raw string literals, and
/// char literals are lexed over, so a `"{"` or a `// }` inside a test
/// body cannot skew the depth. The vector is indexed like
/// `text.lines()` (one entry per line, trailing newline excluded).
/// This has to stay a small hand lexer rather than a real Rust parser:
/// it only needs to be right about token boundaries, and the
/// always-balance check in [`strip_cfg_test_regions`] turns any
/// residual miscount into a loud failure instead of a silent pass.
fn line_brace_deltas(text: &str) -> Vec<i64> {
    #[derive(Clone, Copy, PartialEq)]
    enum Lex {
        Normal,
        LineComment,
        BlockComment(usize),
        Str,
        Raw(usize),
    }
    fn utf8_len(first: u8) -> usize {
        if first < 0x80 {
            1
        } else if first >= 0xF0 {
            4
        } else if first >= 0xE0 {
            3
        } else {
            2
        }
    }
    fn is_ident(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_'
    }
    /// `(prefix_len, hashes)` if a raw-string opening (`r#"`, `br##"`)
    /// starts at `i`, else `None`.
    fn raw_string_at(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
        if i > 0 && is_ident(bytes[i - 1]) {
            return None;
        }
        let prefix = if bytes[i] == b'r' {
            1
        } else if bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'r') {
            2
        } else {
            return None;
        };
        let mut j = i + prefix;
        let mut hashes = 0;
        while bytes.get(j) == Some(&b'#') {
            hashes += 1;
            j += 1;
        }
        (bytes.get(j) == Some(&b'"')).then_some((prefix, hashes))
    }
    /// Index just past the closing `'` if a char literal starts at `i`
    /// (which indexes the opening `'`), else `None` (a lifetime).
    fn char_literal_end(bytes: &[u8], i: usize) -> Option<usize> {
        let first = *bytes.get(i + 1)?;
        if first == b'\n' {
            return None;
        }
        if first == b'\\' {
            let mut j = i + 2;
            match bytes.get(j) {
                Some(b'u') if bytes.get(j + 1) == Some(&b'{') => {
                    j += 2;
                    while matches!(bytes.get(j), Some(b) if *b != b'}') {
                        j += 1;
                    }
                    j += 1;
                }
                Some(b'x') => {
                    j += 1;
                    for _ in 0..2 {
                        if bytes.get(j).is_some_and(|b| b.is_ascii_hexdigit()) {
                            j += 1;
                        }
                    }
                }
                Some(_) => j += 1,
                None => return None,
            }
            (bytes.get(j) == Some(&b'\'')).then_some(j + 1)
        } else {
            let j = i + 1 + utf8_len(first);
            (bytes.get(j) == Some(&b'\'')).then_some(j + 1)
        }
    }

    let bytes = text.as_bytes();
    let mut lex = Lex::Normal;
    let mut deltas: Vec<i64> = vec![0];
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        let next = bytes.get(i + 1).copied();
        match lex {
            Lex::Normal => {
                if byte == b'\n' {
                    deltas.push(0);
                    i += 1;
                } else if byte == b'/' && next == Some(b'/') {
                    lex = Lex::LineComment;
                    i += 2;
                } else if byte == b'/' && next == Some(b'*') {
                    lex = Lex::BlockComment(1);
                    i += 2;
                } else if let Some((prefix, hashes)) = raw_string_at(bytes, i) {
                    lex = Lex::Raw(hashes);
                    i += prefix + hashes + 1;
                } else if byte == b'"' {
                    lex = Lex::Str;
                    i += 1;
                } else if byte == b'\'' {
                    // Char literal (consume whole) or lifetime (skip quote).
                    i = char_literal_end(bytes, i).unwrap_or(i + 1);
                } else {
                    if byte == b'{' {
                        *deltas.last_mut().expect("delta") += 1;
                    } else if byte == b'}' {
                        *deltas.last_mut().expect("delta") -= 1;
                    }
                    i += 1;
                }
            }
            Lex::LineComment => {
                if byte == b'\n' {
                    lex = Lex::Normal;
                    deltas.push(0);
                }
                i += 1;
            }
            Lex::BlockComment(depth) => {
                if byte == b'/' && next == Some(b'*') {
                    lex = Lex::BlockComment(depth + 1);
                    i += 2;
                } else if byte == b'*' && next == Some(b'/') {
                    lex = if depth == 1 {
                        Lex::Normal
                    } else {
                        Lex::BlockComment(depth - 1)
                    };
                    i += 2;
                } else {
                    if byte == b'\n' {
                        deltas.push(0);
                    }
                    i += 1;
                }
            }
            Lex::Str => match byte {
                b'\\' => {
                    if next == Some(b'\n') {
                        deltas.push(0);
                    }
                    i += 2;
                }
                b'"' => {
                    lex = Lex::Normal;
                    i += 1;
                }
                b'\n' => {
                    deltas.push(0);
                    i += 1;
                }
                _ => i += 1,
            },
            Lex::Raw(hashes) => {
                if byte == b'"' && (0..hashes).all(|k| bytes.get(i + 1 + k) == Some(&b'#')) {
                    lex = Lex::Normal;
                    i += 1 + hashes;
                } else {
                    if byte == b'\n' {
                        deltas.push(0);
                    }
                    i += 1;
                }
            }
        }
    }
    deltas
}

/// Brace depth is counted with [`line_brace_deltas`], which lexes over
/// comments and literals, so braces inside strings/chars/comments do
/// not skew it. A skipped region that never balances before EOF is a
/// hard failure (panic with the region's start line) rather than a
/// silent overskip that could hide production code. Blank and comment
/// lines between the attribute and its item do not break the
/// association.
fn strip_cfg_test_regions(text: &str) -> String {
    let deltas = line_brace_deltas(text);
    let mut kept = String::with_capacity(text.len());
    let mut depth: i64 = 0;
    // Depth to return to for the region currently being skipped.
    let mut skip_until: Option<i64> = None;
    // 1-based line where the current skipped region started (for the
    // unbalanced-region failure below).
    let mut skip_start_line: usize = 0;
    let mut pending_test_attr = false;
    for (index, line) in text.lines().enumerate() {
        let delta = deltas.get(index).copied().unwrap_or(0);
        let trimmed = line.trim();
        if let Some(until) = skip_until {
            depth += delta;
            if depth <= until {
                skip_until = None;
            }
            continue;
        }
        if pending_test_attr && (trimmed.is_empty() || trimmed.starts_with("//")) {
            continue;
        }
        // Normalize whitespace away before matching, so spellings like
        // `#[ cfg ( test ) ]` match too, and allow a trailing comment
        // after the attribute (`#[cfg(test)] // fixture probe`) — the
        // item then starts on the next line, as with a bare attribute.
        let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        if let Some(rest) = compact.strip_prefix("#[cfg(test)]") {
            if rest.is_empty() || rest.starts_with("//") {
                pending_test_attr = true;
                continue;
            }
            // The item starts on the attribute line itself.
            let before = depth;
            depth += delta;
            if depth > before {
                skip_until = Some(before);
                skip_start_line = index + 1;
            }
            continue;
        }
        if pending_test_attr {
            // First real line after the attribute: `mod tests` or a
            // `#[cfg(test)]` item — skip it (and its body) entirely.
            pending_test_attr = false;
            let before = depth;
            depth += delta;
            if depth > before {
                skip_until = Some(before);
                skip_start_line = index + 1;
            }
            continue;
        }
        depth += delta;
        kept.push_str(line);
        kept.push('\n');
    }
    assert!(
        skip_until.is_none(),
        "#[cfg(test)] region starting at line {skip_start_line} never balances \
         before EOF (depth {depth}); refusing to guess where it ends"
    );
    assert!(
        !pending_test_attr,
        "#[cfg(test)] attribute at end of file has no item to skip"
    );
    kept
}

fn offenders(root: &Path, files: &[PathBuf], needle: &str, allow: &[&str]) -> Vec<String> {
    files
        .iter()
        .filter(|path| {
            let rel = relative(root, path);
            !allow.contains(&rel.as_str()) && strip_cfg_test_regions(&read(path)).contains(needle)
        })
        .map(|path| relative(root, path))
        .collect()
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
        "crates/app/src/pipe_server.rs",
        // Test-only: bridge/tests.rs, split out of bridge/mod.rs by
        // I5. Its locked-drop-file fixture opens the source with an
        // exclusive CreateFileW share-mode-0 lock (and CloseHandle)
        // inside a #[cfg(windows)] #[test]; as a separate file it is
        // outside the inline #[cfg(test)] stripping (the same
        // convention as the flow_tests/engine.rs entries below).
        "crates/app/src/bridge/tests.rs",
    ];
    for path in &files {
        let rel = relative(&root, path);
        if rel.starts_with("crates/platform/") || APP_ALLOWLIST.contains(&rel.as_str()) {
            continue;
        }
        if strip_cfg_test_regions(&read(path)).contains("windows_sys") {
            bad.push(rel);
        }
    }
    assert!(
        bad.is_empty(),
        "windows_sys used outside the platform layer:\n{}",
        bad.join("\n")
    );
}

#[test]
fn process_spawning_stays_in_known_modules() {
    let root = workspace_root();
    let files = src_files(&root);
    // Every module that legitimately shells out today. A new entry here is
    // a deliberate decision (the host-action modules own their commands);
    // anywhere else, spawning belongs behind one of these doors.
    const ALLOWLIST: &[&str] = &[
        "crates/app/src/actions/ctl.rs",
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
        "crates/app/src/gpu_probe.rs",
        "crates/app/src/host_facts/mod.rs",
        "crates/app/src/host_setup.rs",
        "crates/app/src/installer.rs",
        "crates/app/src/qmp.rs",
        "crates/app/src/snapshot.rs",
        // Moved from ui/mod.rs in the ui split: appearance.rs owns the
        // OS appearance probes (reg.exe/gsettings) that spawn processes.
        "crates/app/src/ui/appearance.rs",
        "crates/app/src/update_check/install.rs",
        // vm/mod.rs keeps the `tool_version` probe (a bounded
        // `--version` spawn) that lived in vm.rs before the vm split.
        "crates/app/src/vm/mod.rs",
        // vm/create.rs owns `provision_vm`'s spawns, moved verbatim
        // from vm.rs in the vm split: the bundled reims-util firmware
        // setup and the qemu-img system-disk creation run there.
        "crates/app/src/vm/create.rs",
        // Linux clipboard/monitor discovery shells out to system tools
        // (wl-copy/wl-paste/xclip, xrandr) by design; the Windows paths
        // in those files spawn nothing.
        "crates/platform/src/clipboard.rs",
        "crates/platform/src/monitors.rs",
        // Linux QEMU-process tuning shells out to taskset by design
        // (affinity only, non-fatal on failure); the Windows path in
        // that file spawns nothing.
        "crates/platform/src/cpu.rs",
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
        // output.rs is the designated leaf all host probes funnel
        // through (`run_bounded`/`run_trimmed`): host_facts delegates
        // here instead of spawning unbounded output() itself.
        "crates/app/src/output.rs",
        // qimg.rs owns the single `qemu-img info` invocation shared by
        // disk compaction and snapshot listing (deduplicated from both).
        "crates/app/src/qimg.rs",
        // proc.rs is platform's shared bounded tool runner + PATH
        // lookup; clipboard.rs/monitors.rs delegate their spawns here.
        "crates/platform/src/proc.rs",
        // reims-clip-tool delegates to wl-copy/wl-paste on Wayland by
        // design (the bundled helper owns the session-tool choice) and
        // self-spawns its serving daemon (x11/daemon.rs).
        "crates/clip-tool/src/main.rs",
        "crates/clip-tool/src/wayland.rs",
        "crates/clip-tool/src/x11/daemon.rs",
        // The guest agent's network report shells out to the same
        // short-lived macOS probes the shell agent used (ipconfig,
        // route, mount); they remain subprocesses by design.
        "crates/guest-agent/src/agent/mod.rs",
        // The staged-paste module owns the one remaining subprocess
        // of the queued-typing flow: the bounded `osascript -`
        // keystroke-fallback spawn (the shell agent's snippet 07,
        // kept as a standalone .applescript under the osacompile
        // gate). Split out of agent.rs for the 2800-line cap.
        "crates/guest-agent/src/agent/staged.rs",
        // The macOS pasteboard backend owns the one Finder-scripting
        // spawn: the bounded `osascript -` front-window-folder probe
        // behind the trait's `finder_frontmost_folder` (the stock
        // keystroke snippet's sibling, kept as a standalone
        // .applescript under the same osacompile gate). AppKit has no
        // public API for another app's window folders.
        "crates/guest-agent/src/macos.rs",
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
    // ui/appearance.rs detects the OS appearance with reg.exe/gsettings
    // (moved from ui/mod.rs in the ui split); nothing else in the widget
    // layer may reach for a subprocess.
    let bad = offenders(
        &root,
        &files,
        "Command::new(",
        &["crates/app/src/ui/appearance.rs"],
    );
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
        "crates/app/src/boot.rs",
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
        "crates/app/src/gpu_probe.rs",
        "crates/app/src/host_facts/vulkan.rs",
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
        // reims-clip-tool is a headless CLI binary by design: its
        // stdout/stderr IS the xclip-compatible interface.
        "crates/clip-tool/src/main.rs",
        "crates/clip-tool/src/x11/mod.rs",
        "crates/clip-tool/src/x11/daemon.rs",
    ];
    let mut bad = Vec::new();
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

fn assert_no_dependency(root: &Path, crate_dir: &str, banned: &[&str]) {
    let text = read(&root.join(crate_dir).join("Cargo.toml"));
    let workspace_text = read(&root.join("Cargo.toml"));
    for dep in banned {
        assert!(
            !crate_depends_on_banned_dep(&text, &workspace_text, dep),
            "{crate_dir} must not depend on {dep} (directly or via \
             [workspace.dependencies] inheritance):\n{}",
            dependencies_section(&text)
        );
    }
}

#[test]
fn crate_dependencies_point_downwards() {
    let root = workspace_root();
    // The core contracts know nothing about hosts, engines, or the app.
    assert_no_dependency(
        &root,
        "crates/core",
        &[
            "reims-studio",
            "reims-platform",
            "reims-engine-mgr",
            "reims-guest-bridge",
            "iced",
            "tokio",
        ],
    );
    assert_no_dependency(
        &root,
        "crates/platform",
        &["reims-studio", "reims-engine-mgr", "reims-guest-bridge"],
    );
    assert_no_dependency(
        &root,
        "crates/engine-mgr",
        &["reims-studio", "reims-platform", "reims-guest-bridge"],
    );
    // The guest bridge is a standalone loopback server: no app, no engine.
    assert_no_dependency(
        &root,
        "crates/guest-bridge",
        &["reims-studio", "reims-platform", "reims-engine-mgr", "iced"],
    );
    // The Vulkan layer selector depends on nothing in the workspace.
    let vk = dependencies_section(&read(&root.join("crates/vk-gpu-select/Cargo.toml")));
    assert!(
        !vk.contains("reims-"),
        "vk-gpu-select must stay dependency-free:\n{vk}"
    );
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
fn cfg_test_region_stripping_hides_test_probes_only() {
    let source = "fn prod() { Command::new(\"x\"); }\n\
#[cfg(test)]\n\
mod tests {\n\
    fn probe() { Command::new(\"powershell.exe\"); }\n\
}\n\
#[cfg(test)]\n\
fn helper() { Command::new(\"y\"); }\n\
fn after() {}\n";
    let stripped = strip_cfg_test_regions(source);
    assert!(stripped.contains("fn prod()"), "{stripped}");
    assert!(stripped.contains("fn after()"), "{stripped}");
    assert!(!stripped.contains("powershell.exe"), "{stripped}");
    assert!(!stripped.contains("mod tests"), "{stripped}");
    assert!(!stripped.contains("fn probe"), "{stripped}");
    assert!(!stripped.contains("fn helper"), "{stripped}");

    // A trailing comment after the attribute, and whitespace inside the
    // attribute brackets, must not break detection: the item on the
    // next line is still test-only.
    let commented = "fn prod() {}\n\
        #[cfg(test)] // fixture probe below\n\
        mod tests {\n\
            fn probe() { Command::new(\"powershell.exe\"); }\n\
        }\n\
        #[ cfg ( test ) ]\n\
        fn spaced_helper() { Command::new(\"y\"); }\n\
        fn after() {}\n";
    let stripped = strip_cfg_test_regions(commented);
    assert!(stripped.contains("fn prod()"), "{stripped}");
    assert!(stripped.contains("fn after()"), "{stripped}");
    assert!(!stripped.contains("powershell.exe"), "{stripped}");
    assert!(!stripped.contains("mod tests"), "{stripped}");
    assert!(!stripped.contains("fn probe"), "{stripped}");
    assert!(!stripped.contains("spaced_helper"), "{stripped}");

    // Braces inside strings, char literals, raw strings, and comments
    // must not skew the depth: production code after the test module
    // stays visible to the ratchets.
    let braced = r##"fn prod() { windows_sys::before(); }
#[cfg(test)]
mod tests {
    fn probe() { let s = "{"; let c = '}'; let r = r#"{"#; let sl = "g//{"; /* } */ Command::new("powershell.exe"); }
}
fn after() { windows_sys::after(); }
"##;
    let stripped = strip_cfg_test_regions(braced);
    assert!(stripped.contains("windows_sys::before"), "{stripped}");
    assert!(
        stripped.contains("windows_sys::after"),
        "production code after the test module must not be skipped: {stripped}"
    );
    assert!(!stripped.contains("powershell.exe"), "{stripped}");
}

#[test]
#[should_panic(expected = "never balances")]
fn cfg_test_region_stripping_fails_loudly_when_unbalanced() {
    let _ = strip_cfg_test_regions("#[cfg(test)]\nmod tests {\n    fn probe() {\n");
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
    const MAX_LINES: usize = 2800;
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
    const ALLOWLIST: &[&str] = &[
        // App production debt. create/input/disk left this list in the
        // same change that added the ratchet (their splits landed
        // first); ctl.rs stays because plan_registration + register
        // are kept together by design, env/network already extracted.
        "crates/app/src/ui/screens/settings.rs", // {1841}
        "crates/app/src/actions/ctl.rs",         // {1359}
        "crates/app/src/diagnose.rs",            // {1289}
        "crates/app/src/actions/update/form.rs", // {1328}
        "crates/app/src/tray.rs",                // {1289}
        "crates/app/src/boot.rs",                // {1239}
        "crates/app/src/suspend/migrate.rs",     // {1234}
        "crates/app/src/ui/screens/setup/configure.rs", // {1230}
        "crates/app/src/actions/update/bridge.rs", // {1131}
        "crates/app/src/actions/update/tick.rs", // {1121}
        "crates/app/src/actions/update/shell.rs", // {1027}
        "crates/app/src/actions/update/vms.rs",  // {1026}
        "crates/app/src/autoinstall/runner.rs",  // {1007}
        // Non-app production debt (core/platform/guest crates).
        "crates/core/src/contracts/vm.rs",        // {2199}
        "crates/guest-agent/src/agent/share.rs",  // {1959}
        "crates/guest-agent/src/bridge.rs",       // {1648}
        "crates/platform/src/preflight.rs",       // {1364}
        "crates/packetbridge/src/lib.rs",         // {1312}
        "crates/packetbridge/src/tap_windows.rs", // {1309}
        "crates/guest-bridge/src/dav.rs",         // {1244}
        "crates/platform/src/clipboard.rs",       // {1272}
        "crates/guest-bridge/src/lib.rs",         // {1048}
        "crates/guest-agent/src/agent/mod.rs",    // {1036}
        "crates/guest-bridge/src/server/clipboard_http.rs", // {1016}
        // Test-only sibling files: behind #[cfg(test)] in the parent,
        // so stripping cannot see their test regions and the whole
        // file counts as production (the flow_tests/engine.rs spawn
        // precedent). Their size is bounded by the 2800-line backstop.
        "crates/app/src/actions/update/tests.rs", // {2184}
        "crates/app/src/actions/ctl/tests.rs",    // {2061}
        "crates/app/src/mcp/tests.rs",            // {1948}
        "crates/app/src/cli_cmd/tests.rs",        // {1477}
        "crates/app/src/flow_tests/setup.rs",     // {1368}
        "crates/app/src/http/tests.rs",           // {1328}
        "crates/core/src/contracts/vm/tests.rs",  // {1242}
        "crates/app/src/bridge/tests.rs",         // {1178}
        "crates/app/src/vm/tests.rs",             // {1060}
        "crates/platform/src/preflight/tests.rs", // {1009}
        "crates/app/src/suspend/tests.rs",        // {1002}
    ];
    let mut bad = Vec::new();
    for path in src_files(&root) {
        let rel = relative(&root, &path);
        if ALLOWLIST.contains(&rel.as_str()) {
            continue;
        }
        let (prod, _total) = prod_and_total_lines(&read(&path));
        if prod > MAX_PROD_LINES {
            bad.push(format!("{rel} ({prod} prod lines)"));
        }
    }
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
    const ALLOWLIST: &[&str] = &[
        "crates/app/src/disk/mod.rs",           // {929}
        "crates/app/src/catalog.rs",            // {905}
        "crates/app/src/tray.rs",               // {842}
        "crates/app/src/vm_clone.rs",           // {753}
        "crates/app/src/autoinstall/runner.rs", // {662}
    ];
    let mut bad = Vec::new();
    for path in src_files(&root) {
        let rel = relative(&root, &path);
        if ALLOWLIST.contains(&rel.as_str()) {
            continue;
        }
        let (prod, total) = prod_and_total_lines(&read(&path));
        let inline_test = total - prod;
        if inline_test > MAX_INLINE_TEST_LINES {
            bad.push(format!("{rel} ({inline_test} inline-test lines)"));
        }
    }
    assert!(
        bad.is_empty(),
        "source files over {MAX_INLINE_TEST_LINES} inline-test lines (move tests \
         to a sibling tests.rs or allowlist the debt here):\n{}",
        bad.join("\n")
    );
}
