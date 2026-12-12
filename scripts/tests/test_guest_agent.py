#!/usr/bin/env python3
"""Contract checks for ``guest-agent/clip-agent.sh``.

The script runs inside the macOS guest under launchd, so CI cannot execute
its AppleScript paths. What can be verified headlessly is held here:

* the script is syntactically valid POSIX sh (``sh -n`` when available);
* every embedded AppleScript heredoc is balanced (`try`/`end try`,
  `on run`/`end run`, no unterminated string literals per line);
* the bridge capabilities the launcher depends on are all present
  (typed clipboard endpoints, the input drain, named-folder mounts);
* outcome counters are bumped at the apply sites and reported back in
  the network report;
* the bounded osascript runner and the staged-paste inject chain actually
  execute against a stub ``osascript`` placed in ``PATH`` (the functions
  are extracted verbatim from ``clip-agent.sh``), so wiring regressions
  like the dropped ``"$@"`` argv forwarding (-1728 on the guest) fail
  here instead of only on real hardware;
* the section-banner TOC in the header matches the banners in the body,
  and the agent stays a single served file (see ``docs/ARCHITECTURE.md``);
* no bashisms sneaked in (`[[ ]]`, arrays, `declare`).

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import base64
import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "guest-agent" / "clip-agent.sh"


def function_body(text: str, name: str) -> str:
    """Text of ``name() { ... }`` (up to the first column-0 closing brace)."""
    start = text.index(f"{name}() {{")
    end = text.index("\n}\n", start)
    return text[start:end]


def function_source(text: str, name: str) -> str:
    """Full ``name() { ... }`` definition, closing brace included.

    Used by the executable stub harness below, which writes the extracted
    definitions verbatim into a temp harness script.
    """
    return function_body(text, name) + "\n}\n"


def _find_posix_sh() -> str | None:
    """A POSIX sh executable: ``PATH`` first, then the Git-for-Windows sh."""
    sh = shutil.which("sh")
    if sh is not None:
        return sh
    for candidate in (
        r"C:\Program Files\Git\bin\sh.exe",
        r"C:\Program Files\Git\usr\bin\sh.exe",
    ):
        if Path(candidate).exists():
            return candidate
    return None


def _msys_path(path: Path) -> str:
    """Windows path spelled the way Git/MSYS sh expects (``/c/...``).

    A no-op off Windows (and for paths without a drive letter), so the
    harness also runs under a native POSIX sh in CI.
    """
    resolved = path.resolve()
    if not resolved.drive:
        return resolved.as_posix()
    drive = resolved.drive.rstrip(":").lower()
    rest = resolved.as_posix().split(":", 1)[1]
    return f"/{drive}{rest}"


def applescript_blocks(text: str) -> list[str]:
    """Bodies of every ``<<'APPLESCRIPT' ... APPLESCRIPT`` heredoc."""
    blocks: list[str] = []
    lines = text.splitlines()
    index = 0
    while index < len(lines):
        if "<<'APPLESCRIPT'" in lines[index]:
            body: list[str] = []
            index += 1
            while index < len(lines) and lines[index].strip() != "APPLESCRIPT":
                body.append(lines[index])
                index += 1
            blocks.append("\n".join(body))
        index += 1
    return blocks


class GuestAgentScriptTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.text = SCRIPT.read_text(encoding="utf-8")

    def test_shell_syntax(self) -> None:
        sh = _find_posix_sh()
        if sh is None:
            self.skipTest("no POSIX sh available to syntax-check the script")
        result = subprocess.run(
            [sh, "-n", str(SCRIPT)], capture_output=True, text=True, check=False
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_no_bashisms(self) -> None:
        self.assertNotIn("[[", self.text)
        self.assertIsNone(re.search(r"^\s*declare\s", self.text, re.MULTILINE))
        self.assertIsNone(re.search(r"^\s*function\s", self.text, re.MULTILINE))

    def test_applescript_blocks_are_balanced(self) -> None:
        blocks = applescript_blocks(self.text)
        self.assertGreaterEqual(len(blocks), 3, "expected the clipboard/input blocks")
        for block in blocks:
            self.assertEqual(
                len(re.findall(r"(?m)^\s*try\s*$", block)),
                len(re.findall(r"(?m)^\s*end try\s*$", block)),
                f"unbalanced try in:\n{block}",
            )
            if "on run" in block:
                self.assertIn("end run", block)
            for line in block.splitlines():
                # No string literal may swallow the end of its line.
                self.assertEqual(
                    line.count('"') % 2, 0, f"unterminated string in: {line!r}"
                )

    def test_staged_paste_writes_string_directly_with_readback(self) -> None:
        stage = function_body(self.text, "stage_paste_snapshot")
        # Pasteboard-level write (no NSPasteboardItem/writeObjects path).
        self.assertIn(
            "pb's setString:(theText) forType:"
            "(current application's NSPasteboardTypeString)",
            stage,
        )
        self.assertIn(
            'if stagedSetOk is false then error "cannot set staged string"',
            stage,
        )
        # Read-back verification with full-equality compare.
        self.assertIn(
            "pb's stringForType:(current application's NSPasteboardTypeString)",
            stage,
        )
        self.assertIn("(readBack as text) is not equal to (theText as text)", stage)
        self.assertIn('error "staged string readback mismatch"', stage)
        self.assertNotIn("stagedItem", stage)
        self.assertNotIn("writeObjects:({stagedItem})", stage)
        # Order: clear -> write -> readback -> markers -> staged-cc, so a
        # readback failure aborts before staged-cc is persisted.
        clear_at = stage.index("pb's clearContents()")
        set_at = stage.index("pb's setString:(theText)")
        readback_at = stage.index("pb's stringForType:")
        markers_at = stage.index('pb\'s setString:("") forType:("org.nspasteboard.TransientType")')
        staged_cc_at = stage.index('snapDir & "/staged-cc"')
        self.assertLess(clear_at, set_at)
        self.assertLess(set_at, readback_at)
        self.assertLess(readback_at, markers_at)
        self.assertLess(markers_at, staged_cc_at)
        # Markers stay best-effort (try/end try), one per stealth type.
        for marker in (
            "org.nspasteboard.TransientType",
            "org.nspasteboard.AutoGeneratedType",
            "org.nspasteboard.ConcealedType",
        ):
            self.assertIn(f'pb\'s setString:("") forType:("{marker}")', stage)
        self.assertIn(
            'try\n        pb\'s setString:("") '
            'forType:("org.nspasteboard.TransientType")\n    end try',
            stage,
        )

    def test_bridge_capabilities_present(self) -> None:
        for needle in (
            "/clipboard/meta",
            "/clipboard/bytes/",
            "/clipboard/image",
            "/clipboard/from-files",
            "/clipboard/ack",
            "/files/$(url_encode_path",
            "/input/drain",
            "/dav-manifest/",
            "/davf/",
            ".reims-folders",
            "NSPasteboardTypePNG",
            "NSUTF8StringEncoding",
            "NSFilenamesPboardType",
            "/sync.lock",
            "/mount.lock",
            'ln "$lock_tmp" "$lock_file"',
            'mv "$lock_file" "$lock_trash"',
            "try_lock",
            "release_lock",
            "run_osascript_bounded",
            "sync_deleted",
            'kill -0 "$lock_pid"',
            "/input/paste",
            "org.nspasteboard.TransientType",
            "org.nspasteboard.AutoGeneratedType",
            "org.nspasteboard.ConcealedType",
            "/active-window",
            "maybe_start_wingeom",
            "maybe_start_overlay",
            "overlay-state.json",
            "mount_webdav -S -a 3",
            "mount-node",
            "probe_mount_live",
            "Desktop/ReimsShare",
            "to keystroke typeText",
        ):
            self.assertIn(needle, self.text)

    def test_lock_protocol_is_hardlink_file_based(self) -> None:
        # Old directory-lock protocol must be gone entirely.
        self.assertNotIn("try_dir_lock", self.text)
        self.assertNotIn("release_dir_lock", self.text)
        self.assertNotIn("$lock_dir/owner", self.text)
        self.assertNotIn('mkdir "$lock_dir"', self.text)
        # Acquire: atomic hardlink publish of the token temp file, dead-pid
        # takeover by renaming the lockfile aside to a unique trash name.
        acquire = function_body(self.text, "try_lock")
        self.assertIn('ln "$lock_tmp" "$lock_file"', acquire)
        self.assertIn('mv "$lock_file" "$lock_trash"', acquire)
        self.assertIn('kill -0 "$lock_pid"', acquire)
        self.assertIn('rm -f "$lock_tmp"', acquire)
        # Release: token-gated (second field) removal of the lockfile.
        release = function_body(self.text, "release_lock")
        self.assertIn("awk '{print $2}'", release)
        self.assertIn('rm -f "$1"', release)
        # All callers use the new internal names.
        self.assertIn('try_lock "$sync_lock"', self.text)
        self.assertIn('release_lock "$sync_lock"', self.text)
        self.assertIn('try_lock "$mount_lock"', self.text)
        self.assertIn('release_lock "$mount_lock"', self.text)

    def test_outcome_counters_are_bumped_and_reported(self) -> None:
        for counter in (
            "typed_files_applied",
            "typed_files_failed",
            "typed_image_applied",
            "typed_image_failed",
            "input_typed",
            "input_failed",
            "input_wedged",
            "sync_downloaded",
            "sync_uploaded",
            "sync_conflicts",
            "sync_errors",
            "sync_deleted",
            "guest_files_uploaded",
            "guest_files_failed",
        ):
            # Listed in the network report, and bumped at an apply site
            # (directly or via the once-per-id failure helper) — a bare
            # second mention in the report builder is not enough.
            self.assertGreaterEqual(
                self.text.count(counter),
                2,
                f"{counter} must be bumped and reported",
            )
            self.assertTrue(
                f"bump_counter {counter}" in self.text
                or f"note_typed_failure {counter}" in self.text,
                f"{counter} must be bumped at an apply site",
            )
        self.assertIn("bump_counter", self.text)
        self.assertIn("mounted=", self.text)

    def test_bounded_osascript_inventory(self) -> None:
        # Every osascript invocation must go through the bounded helper:
        # the raw command appears exactly once, inside run_osascript_bounded,
        # which stages stdin and delegates the poll loop to run_bounded.
        self.assertEqual(self.text.count("osascript -"), 1)
        helper = function_body(self.text, "run_osascript_bounded")
        self.assertIn("osascript -", helper)
        # argv forwarding is load-bearing: callers pass on-run argv
        # after secs/out/err (stage: textPath+snapDir, restore: cc/dir/
        # manifest, ...). osascript only delivers args placed AFTER the
        # stdin "-"; dropping "$@" here made every argv script die with
        # "Can't get item 1 of {}" (-1728) on the guest. Pin the exact
        # forwarding shape so the regression cannot silently return.
        self.assertIn('osascript - "$@"', helper)
        self.assertNotIn("osascript -\n", helper)
        self.assertIn("run_bounded", helper)
        runner = function_body(self.text, "run_bounded")
        self.assertIn("return 124", runner)
        self.assertIn('kill -9 "$rb_pid"', runner)
        self.assertIn('wait "$rb_pid"', runner)
        self.assertGreaterEqual(self.text.count("run_osascript_bounded"), 8)

    def test_lock_mutex_serializes_takeover_and_release(self) -> None:
        acquire = function_body(self.text, "try_lock")
        # Trash verification (token + full contents) and the restore
        # rename must both live inside try_lock: deleting the verify
        # block fails this test.
        self.assertIn('[ "$lock_trash_token" = "$lock_sampled_token" ]', acquire)
        self.assertIn('[ "$lock_trash_contents" = "$lock_contents" ]', acquire)
        self.assertIn('mv "$lock_file" "$lock_trash"', acquire)
        self.assertEqual(acquire.count('mv "$lock_trash" "$lock_file"'), 1)
        self.assertLess(
            acquire.index('[ "$lock_trash_token"'),
            acquire.index('mv "$lock_trash" "$lock_file"'),
        )
        # Exactly two hardlink publish sites: the fast publish and the
        # retry/placeholder publish inside the mutex.
        self.assertEqual(acquire.count('ln "$lock_tmp" "$lock_file"'), 2)
        # Sample + dead check happen inside the mutex, before the rename.
        self.assertIn("lock_mutex_acquire", acquire)
        self.assertIn("lock_mutex_release", acquire)
        self.assertLess(
            acquire.index("lock_mutex_acquire"),
            acquire.index('kill -0 "$lock_pid"'),
        )
        self.assertLess(
            acquire.index('kill -0 "$lock_pid"'),
            acquire.index('mv "$lock_file" "$lock_trash"'),
        )
        # Final belt: lockfile token re-read before reporting success.
        self.assertIn("lock_final_token", acquire)
        # Release on the mutex-held path: token check + rm inside the
        # same mutex. (The mutexless claim-by-rename fallback is the
        # documented exception; its needles live in the round-4
        # fallback test below. The absolutes here are scoped to the
        # mutex-held path with no steal in flight, matching the header.)
        release = function_body(self.text, "release_lock")
        self.assertIn("lock_mutex_acquire", release)
        self.assertLess(
            release.index("lock_mutex_acquire"), release.index('rm -f "$1"')
        )
        self.assertLess(
            release.index('rm -f "$1"'), release.index("lock_mutex_release")
        )
        # Mutex primitives: mkdir spin, owner pid file, steal rules.
        mutex_acquire = function_body(self.text, "lock_mutex_acquire")
        self.assertIn('mkdir "$lock_mutex_dir"', mutex_acquire)
        self.assertIn('${lock_mutex_dir}/pid', mutex_acquire)
        self.assertIn("sleep 0.1", mutex_acquire)
        self.assertIn("stat -f '%d %i %m'", mutex_acquire)
        self.assertIn("-gt 5", mutex_acquire)
        mutex_release = function_body(self.text, "lock_mutex_release")
        self.assertIn('rmdir "$lock_mutex_rel_dir"', mutex_release)
        # try_sync_lock clears its kept token on failure.
        self.assertIn('sync_lock_token=""', function_body(self.text, "try_sync_lock"))

    def test_bare_call_pid_and_token_globals(self) -> None:
        # No command-substitution calls (their subshells would lose the
        # pid or the fallback counter); empty pid fails safe in try_lock.
        self.assertNotIn("$(self_pid", self.text)
        self.assertNotIn("$(new_lock_token", self.text)
        pid_body = function_body(self.text, "self_pid")
        self.assertIn("BASHPID", pid_body)
        self.assertNotIn('self_pid_value="$$"', pid_body)
        token_body = function_body(self.text, "new_lock_token")
        self.assertIn(
            'lock_token_value="${self_pid_value:-$$}-$(date +%s)-${lock_token_counter}"',
            token_body,
        )
        # The fallback must learn self_pid_value with a bare call first.
        self.assertLess(token_body.index("self_pid\n"), token_body.index("self_pid_value"))
        self.assertNotIn("printf", token_body)
        acquire = function_body(self.text, "try_lock")
        self.assertIn("''|*[!0-9]*) return 1", acquire)

    def test_background_sync_worker_acquires_lock_directly(self) -> None:
        start = self.text.index("# Sync runs in the background under the shared lock")
        seg = self.text[start : start + 1500]
        self.assertIn("new_lock_token", seg)
        self.assertIn('try_lock "$sync_lock" "$sync_bg_token" "$self_pid_value"', seg)
        self.assertLess(seg.index('try_lock "$sync_lock"'), seg.index("sync_share_roots"))
        self.assertLess(
            seg.index("sync_share_roots"), seg.index('release_lock "$sync_lock"')
        )

    def test_atomic_folders_fetch_and_typed_sync_order(self) -> None:
        fetch = function_body(self.text, "fetch_folders_file")
        self.assertIn(".tmp-$$", fetch)
        self.assertIn('mv "$folders_tmp_file" "$folders_fetched_file"', fetch)
        self.assertNotIn(
            'bridge_download "${url}/dav/.reims-folders" "$folders_fetched_file"',
            fetch,
        )
        loop = self.text[self.text.index("\nwhile true; do") :]
        self.assertEqual(loop.count("sync_guest_typed || true"), 1)
        self.assertLess(
            loop.index("sync_guest_typed || true"),
            loop.index('if [ -n "${remote}" ]'),
        )

    def test_longpoll_policy_cache_and_loop_order(self) -> None:
        # The foreground longpoll helper: no -f (the status code is the
        # result), headers+body to files, policy header parsed into the
        # clip_* globals, snapshot only refreshed on a 200.
        helper = function_body(self.text, "bridge_longpoll_meta")
        self.assertIn("--connect-timeout 2", helper)
        self.assertIn("--max-time", helper)
        self.assertIn("-D \"$lp_headers_file\"", helper)
        self.assertIn("-w '%{http_code}'", helper)
        self.assertNotIn("curl -f", helper)
        self.assertIn("grep -i '^X-Clip-Policy:'", helper)
        self.assertIn('clip_enabled="${lp_kv#enabled=}"', helper)
        self.assertIn('clip_direction="${lp_kv#dir=}"', helper)
        self.assertIn('if [ "$lp_status" = "200" ]', helper)
        # Defaults allow everything until the first bridge answer, and
        # the first longpoll starts at since=0 (a set slot answers at
        # once; the never-set slot waits/304s — S8c).
        self.assertIn('clip_enabled=1', self.text)
        self.assertIn('clip_sync_files=1', self.text)
        self.assertIn("lp_since=0", self.text)
        # The meta fetch moved out of apply_typed_from_host into the
        # longpoll snapshot; bytes/image downloads run through the
        # background .part polling helper (progress + cancel).
        apply = function_body(self.text, "apply_typed_from_host")
        self.assertIn('meta_kind="$lp_meta_kind"', apply)
        self.assertNotIn('/clipboard/meta" "$meta_tmp_file"', self.text)
        self.assertIn("bridge_download_bg", apply)
        self.assertIn(".part", apply)
        self.assertIn("transfer_wait_bg", apply)
        # Loop order: longpoll first, then the mount/frontmost cadences,
        # clipboard blocks, apply, and /input/drain AFTER all clipboard
        # work (the documented IME coordination point). The fixed
        # sleep 1 pacing is gone; errors pace with sleep 2.
        loop = self.text[self.text.index("\nwhile true; do") :]
        self.assertIn(
            'bridge_longpoll_meta "${url}/clipboard/meta?since=${lp_since}&wait=1" 1',
            loop,
        )
        self.assertLess(
            loop.index("bridge_longpoll_meta"), loop.index("maybe_start_mount_tick")
        )
        self.assertLess(
            loop.index("maybe_start_mount_tick"),
            loop.index("sync_guest_typed || true"),
        )
        self.assertLess(
            loop.index("sync_guest_typed || true"),
            loop.index("apply_typed_from_host || true"),
        )
        self.assertLess(
            loop.index("apply_typed_from_host || true"),
            loop.index("type_queued_input || true"),
        )
        self.assertIn("/input/drain stays AFTER all clipboard work", loop)
        self.assertNotIn("\n  sleep 1\n", loop)
        self.assertIn("sleep 2", loop)
        self.assertIn('clip_enabled=0', loop)
        # Policy gates: image upload before its osascript capture, files
        # upload after detection but before the upload, legacy text
        # upload in the loop, and every apply kind in apply_typed.
        image = function_body(self.text, "sync_guest_image")
        self.assertLess(
            image.index("guest_upload_allowed image"),
            image.index("run_osascript_bounded"),
        )
        files = function_body(self.text, "sync_guest_files")
        self.assertLess(
            files.index("guest_upload_allowed files"),
            files.index("bridge_post_file_bg"),
        )
        self.assertIn("guest_upload_allowed text", loop)
        for kind in ("text", "files", "image"):
            self.assertIn(f"host_apply_allowed {kind}", apply)
        # The combined checks themselves: master switch + direction.
        for name in ("guest_upload_allowed", "host_apply_allowed"):
            body = function_body(self.text, name)
            self.assertIn('"$clip_enabled" = "1"', body)
            self.assertIn("clip_direction", body)

    def test_guest_detect_unconditional_and_empty_meta_never_acked(self) -> None:
        # S8c: the never-set slot (meta id=0) must never be applied or
        # acked — the empty-slot longpoll spin acked/applied nothing
        # at full speed — and guest-to-host detection/upload must run
        # on EVERY longpoll branch (200/304/error/503), not only
        # inside the clipboard_block_ok host-apply guard.
        ack = function_body(self.text, "post_ack")
        self.assertIn('[ "$1" -gt 0 ]', ack)
        self.assertLess(
            ack.index('[ "$1" -gt 0 ]'), ack.index("bridge_post_stdin_fast")
        )
        helper = function_body(self.text, "bridge_longpoll_meta")
        self.assertIn('[ "$lp_meta_id" -gt 0 ]', helper)
        apply = function_body(self.text, "apply_typed_from_host")
        self.assertIn('[ "$meta_id" -eq 0 ]', apply)
        # The id-0 guard precedes every kind branch, so no branch can
        # apply the empty slot or overwrite host_last_id with 0.
        self.assertLess(
            apply.index('[ "$meta_id" -eq 0 ]'),
            apply.index('case "$meta_kind" in'),
        )
        loop = self.text[self.text.index("\nwhile true; do") :]
        self.assertIn(
            "Guest-to-host detection and upload run on EVERY tick", loop
        )
        sync_at = loop.index("sync_guest_typed || true")
        first_guard = loop.index('if [ "$clipboard_block_ok" -eq 1 ]; then')
        legacy_at = loop.index('bridge_post_stdin_fast "${url}/clipboard"')
        apply_at = loop.index("apply_typed_from_host || true")
        second_guard = loop.rindex(
            'if [ "$clipboard_block_ok" -eq 1 ]; then', 0, apply_at
        )
        # Typed detect sits before the first host-apply guard opens,
        # i.e. at loop level: it runs on 200, 304 and error ticks.
        self.assertLess(sync_at, first_guard)
        # The legacy text upload sits after that guard's closing
        # loop-level `fi` and before the typed-apply guard: outside
        # both host-apply blocks, after sync (this tick's
        # clip_has_files) and after the host text apply.
        self.assertLess(sync_at, legacy_at)
        self.assertIn("\n  fi\n", loop[first_guard:legacy_at])
        self.assertLess(legacy_at, second_guard)
        self.assertLess(second_guard, apply_at)

    def test_paste_retention_fast_routing_and_bounded_commands(self) -> None:
        inject = function_body(self.text, "inject_text_paste")
        # Staged changeCount is persisted at stage time (temp+mv inside
        # the snap dir, never a direct in-place write) and a retained
        # snapshot is restored before anything is removed. The shell
        # must not rewrite the AS atomic manifest.txt; it only verifies
        # that the AS-written file exists after a successful stage.
        self.assertIn('mv "$paste_manifest_tmp" "${paste_snap_dir}/manifest"', inject)
        self.assertIn('printf \'%s\' "$staged_cc" > "$paste_manifest_tmp"', inject)
        self.assertNotIn('tail -n +3 > "${paste_snap_dir}/manifest.txt"', inject)
        self.assertIn('[ ! -f "${paste_snap_dir}/manifest.txt" ]', inject)
        self.assertIn('cat "${paste_snap_dir}/manifest"', inject)
        self.assertLess(
            inject.index("restore_paste_snapshot"),
            inject.index('rm -rf "$paste_snap_dir"'),
        )
        # Fast (no-retry) routing for per-tick calls; bulk stays retrying.
        self.assertIn("bridge_post_stdin_fast", function_body(self.text, "post_ack"))
        self.assertIn(
            "bridge_download_fast", function_body(self.text, "type_queued_input")
        )
        self.assertIn(
            "bridge_post_stdin_fast", function_body(self.text, "report_frontmost")
        )
        self.assertNotIn("--retry", function_body(self.text, "bridge_post_file_bg"))
        self.assertIn("--retry 2", function_body(self.text, "bridge_download"))
        # Detection failure (timeout or any error) assumes files;
        # frontmost gates on runner rc; pbpaste/pbcopy/sips run bounded.
        detect = function_body(self.text, "sync_guest_typed")
        self.assertIn('[ "$detect_rc" -ne 0 ]', detect)
        front = function_body(self.text, "report_frontmost")
        self.assertIn("front_rc=$?", front)
        self.assertIn('[ "$front_rc" -ne 0 ]', front)
        self.assertIn("run_bounded 5", function_body(self.text, "pbpaste_safe"))
        self.assertIn("run_bounded 5", function_body(self.text, "pbcopy_safe"))
        self.assertIn("run_bounded 10", function_body(self.text, "sync_guest_image"))
        # link_root failure propagates out of ensure_root_layout.
        layout = function_body(self.text, "ensure_root_layout")
        self.assertIn('link_root "$1" "$root_node" || return 1', layout)
        self.assertIn('link_root "$1" "$root_sync" || return 1', layout)

    def test_paste_wedge_quarantine_and_last_error_telemetry(self) -> None:
        inject = function_body(self.text, "inject_text_paste")
        quarantine = function_body(self.text, "quarantine_wedged_paste_snap")
        setter = function_body(self.text, "set_input_last_error")
        signal = function_body(self.text, "bridge_post_paste_signal")
        typed = function_body(self.text, "type_queued_input")
        # Wedge quarantine: rename the retained snap aside with a
        # unix-ts suffix (preserved for recovery, never deleted),
        # bump input_wedged, keep only the latest 3 wedged dirs, and
        # fail only when the rename itself fails.
        self.assertIn("paste-snap.wedged.", quarantine)
        self.assertIn(
            'mv "$paste_snap_dir" "$paste_wedged_dir" 2>/dev/null || return 1',
            quarantine,
        )
        self.assertIn("bump_counter input_wedged", quarantine)
        self.assertIn("date +%s", quarantine)
        self.assertIn("-name 'paste-snap.wedged.*'", quarantine)
        self.assertIn("paste_wedged_total - 3", quarantine)
        self.assertIn('rm -rf "$paste_wedged_old"', quarantine)
        # Prune order is numeric by timestamp suffix, not lexical
        # (lexical would prune a fresh 10-digit ts ahead of short
        # fake/legacy suffixes).
        self.assertIn("sort -n", quarantine)
        # Chosen semantics: exactly one failed restore in THIS call
        # quarantines and the same inject proceeds to a fresh stage --
        # no longer aborting until some later call. The retained
        # restore attempt precedes the quarantine, which precedes the
        # fresh mkdir/stage; retained state is reset on success.
        self.assertIn("Wedge quarantine", inject)
        self.assertLess(
            inject.index("restore_paste_snapshot"),
            inject.index("quarantine_wedged_paste_snap"),
        )
        self.assertLess(
            inject.index("quarantine_wedged_paste_snap"),
            inject.index('mkdir -p "$paste_snap_dir"'),
        )
        self.assertLess(
            inject.index("quarantine_wedged_paste_snap"),
            inject.index("stage_paste_snapshot"),
        )
        self.assertIn("if quarantine_wedged_paste_snap; then", inject)
        self.assertIn(
            "paste_retained=0",
            inject[inject.index("quarantine_wedged_paste_snap") :],
        )
        # input_last_error vocabulary at the outcome sites: stage
        # (124 = bounded-runner timeout), restore, persist and signal
        # (bridge 504 or curl rc 28) inside inject; decode and the
        # keystroke fallback outcome in type_queued_input.
        for tag in (
            "stage-failed",
            "stage-timeout",
            "restore-failed",
            "persist-failed",
            "signal-failed",
            "signal-timeout",
            "keystroke-failed",
            "ok",
        ):
            self.assertIn(f"set_input_last_error {tag}", self.text, tag)
        self.assertIn("set_input_last_error decode-failed", typed)
        self.assertIn("set_input_last_error keystroke-failed", typed)
        self.assertIn("set_input_last_error ok", typed)
        self.assertIn('[ "$stage_rc" -eq 124 ]', inject)
        self.assertIn('[ "$paste_signal_status" = "504" ]', inject)
        self.assertIn('[ "$signal_rc" -eq 28 ]', inject)
        # The signal status is captured by the dedicated bridge helper
        # into a file (a pipeline subshell would lose a global), with
        # -w keeping only the final attempt's code under --retry.
        self.assertIn("bridge_post_paste_signal", inject)
        self.assertIn("-w '%{http_code}'", signal)
        self.assertIn("tail -c 3", signal)
        self.assertIn('> "$paste_signal_status_file"', signal)
        # Setter sanitizes to [a-z0-9-] and persists the tag; the
        # network report always emits input_last_error ("none" until
        # the first inject) and lists input_wedged among its counters.
        self.assertIn("tr -dc 'a-z0-9-'", setter)
        self.assertIn('> "$input_last_error_file"', setter)
        report_at = self.text.index("report_network() (")
        report_seg = self.text[
            report_at : self.text.index("# --- Outcome counters", report_at)
        ]
        self.assertIn("input_wedged", report_seg)
        self.assertIn("input_last_error=${report_last_error}", report_seg)
        self.assertIn('report_last_error="none"', report_seg)
        self.assertIn("tr -dc 'a-z0-9-'", report_seg)

    def test_network_report_carries_agent_identity(self) -> None:
        # The sh agent stamps its implementation and revision into every
        # /network report (agent_impl=sh, agent_version=<YYYY.MM.DD>): the
        # bridge stores the report verbatim and the launcher only displays
        # it, so the keys ride along for observability across the planned
        # sh -> Rust migration (the Rust agent will send agent_impl=rust
        # with the same keys). Both lines are unconditional, unlike the
        # zero-suppressed counters below them.
        self.assertRegex(self.text, r'(?m)^agent_impl="sh"$')
        self.assertRegex(
            self.text, r'(?m)^agent_version="\d{4}\.\d{2}\.\d{2}"$'
        )
        report_at = self.text.index("report_network() (")
        report_seg = self.text[
            report_at : self.text.index("# --- Outcome counters", report_at)
        ]
        self.assertIn("agent_impl=${agent_impl}", report_seg)
        self.assertIn("agent_version=${agent_version}", report_seg)
        # Emitted before the counter loop, so the identity lines are not
        # gated on any counter being non-zero.
        self.assertLess(
            report_seg.index("agent_impl=${agent_impl}"),
            report_seg.index("for counter_name in"),
        )

    def test_files_apply_prunes_old_clipboard_dirs(self) -> None:
        apply = function_body(self.text, "apply_typed_from_host")
        prune = function_body(self.text, "prune_old_clipboard_dirs")
        # Every applied host->guest files payload stages a fresh
        # ~/ReimsClipboard-<id>/; without pruning the home folder grows
        # by one dir (up to the bridge files cap) per payload forever.
        # The prune lists real staging dirs only (find -type d excludes
        # symlinks), sorted ascending by mtime, keeps the just-applied
        # dir ($1) plus the freshest other, and removes the rest.
        self.assertIn("-name 'ReimsClipboard-*'", prune)
        self.assertIn("-type d", prune)
        self.assertIn("stat -f '%m %N'", prune)
        self.assertIn("sort -n", prune)
        self.assertIn('[ "$prune_path" != "$1" ]', prune)
        self.assertIn('rm -rf "$prune_path"', prune)
        self.assertIn('rm -f "$prune_list_file"', prune)
        # Call site: exactly once, inside the files branch's
        # successful-apply block (after the applied marker is recorded,
        # before the failure branch) — a failed apply prunes nothing,
        # and the current dir is passed explicitly so it can never be
        # the one removed.
        self.assertEqual(apply.count('prune_old_clipboard_dirs "$download_dir"'), 1)
        applied_at = apply.index('if [ "$typed_applied" -eq 1 ]')
        prune_at = apply.index('prune_old_clipboard_dirs "$download_dir"')
        # The apply-failure branch specifically (a cancelled-download
        # note_typed_failure now precedes the prune legitimately).
        failed_at = apply.index("failed apply-failed")
        self.assertLess(applied_at, prune_at)
        self.assertLess(prune_at, failed_at)
        # The timeout-after-write probe also counts as applied, so its
        # path prunes too: the call sits after the rc-124 probe that
        # can set typed_applied=1, not inside the rc==0 arm alone.
        probe_at = apply.index("timeout_write_landed files")
        self.assertLess(probe_at, prune_at)

    def test_err_log_is_pruned_in_place(self) -> None:
        # launchd appends the agent's stderr to StandardErrorPath with
        # no rotation; the loop truncates it in place past 1 MiB on the
        # slow mount cadence instead of letting one long session grow
        # the file without bound.
        plist = (ROOT / "guest-agent" / "reims-clip-agent.plist").read_text(
            encoding="utf-8"
        )
        self.assertIn("<key>StandardErrorPath</key>", plist)
        self.assertIn("/tmp/reims-clip-agent.err.log", plist)
        prune = function_body(self.text, "prune_err_log")
        self.assertIn('agent_err_log_file="/tmp/reims-clip-agent.err.log"', self.text)
        self.assertIn('stat -f %z "$agent_err_log_file"', prune)
        self.assertIn("-gt 1048576", prune)
        self.assertIn(': > "$agent_err_log_file"', prune)
        # Called from the main loop's slow cadence block, not per tick.
        loop_at = self.text.index("while true; do")
        self.assertGreater(self.text.index("prune_err_log || true"), loop_at)
        self.assertIn("prune_err_log || true", self.text[loop_at:])

    def test_all_curl_calls_live_in_bridge_helpers(self) -> None:
        current = ""
        for line in self.text.splitlines():
            match = re.match(r"^([A-Za-z_][A-Za-z0-9_]*)\(\) \{", line)
            if match:
                current = match.group(1)
            elif line == "}":
                current = ""
            if "curl -" in line:
                self.assertTrue(
                    current.startswith("bridge_"),
                    f"raw curl in {current}: {line}",
                )
        self.assertNotIn("\nbridge_curl_get() {", self.text)

    def test_followup_lock_paste_and_routing_contracts(self) -> None:
        # try_lock: the lockfile sample cat sits between the mutex
        # acquire and the takeover rename, and the placeholder publish
        # (second hardlink) lands after that rename.
        acquire = function_body(self.text, "try_lock")
        mutex_at = acquire.index("lock_mutex_acquire")
        self.assertLess(mutex_at, acquire.index('cat "$lock_file"'))
        self.assertLess(
            acquire.index('cat "$lock_file"'),
            acquire.index('mv "$lock_file" "$lock_trash"'),
        )
        self.assertLess(
            acquire.index('mv "$lock_file" "$lock_trash"'),
            acquire.rindex('ln "$lock_tmp" "$lock_file"'),
        )
        # Steal/verify rechecks are present in both lock layers.
        self.assertIn('[ "$lock_trash_token" = "$lock_sampled_token" ]', acquire)
        mutex_acquire = function_body(self.text, "lock_mutex_acquire")
        self.assertIn("lock_mutex_recheck_pid", mutex_acquire)
        self.assertIn(
            '"$lock_mutex_stat_recheck" = "$lock_mutex_stat_sample"',
            mutex_acquire,
        )
        self.assertLess(
            mutex_acquire.index("lock_mutex_stat_recheck"),
            mutex_acquire.index('mv "$lock_mutex_dir" "$lock_mutex_trash"'),
        )
        # release_lock spins the mutex acquire with a 100-try budget.
        release = function_body(self.text, "release_lock")
        self.assertIn("100", release)
        self.assertIn('lock_mutex_acquire "$1" 100', release)
        # inject: the staged-cc persist (temp+mv rename onto
        # "manifest") precedes the /input/paste signal, and the
        # retained-snapshot restore precedes any snapshot removal.
        inject = function_body(self.text, "inject_text_paste")
        self.assertLess(
            inject.index('mv "$paste_manifest_tmp" "${paste_snap_dir}/manifest"'),
            inject.index("/input/paste"),
        )
        self.assertLess(
            inject.index("restore_paste_snapshot"),
            inject.index('rm -rf "$paste_snap_dir"'),
        )
        # Registration stays on the retrying poster (the body-capturing
        # twin, for the bridge-assigned id); the paste signal uses its
        # retrying twin that also captures the HTTP status
        # (bridge_post_paste_signal, for input_last_error).
        self.assertIn(
            'bridge_post_stdin_body "', function_body(self.text, "sync_guest_files")
        )
        self.assertIn('bridge_post_paste_signal "', inject)
        # fetch_folders_file tmp naming carries the self pid suffix.
        fetch = function_body(self.text, "fetch_folders_file")
        self.assertIn("-$self_pid_value", fetch)
        # Signal cleanup kills jobs before touching the snap dir and
        # retains a snapshot bearing a PRE-CLEAR marker (AS manifest.txt
        # or staged-cc) for the next inject.
        cleanup = function_body(self.text, "cleanup_on_signal")
        self.assertLess(
            cleanup.index('kill "$job_pid"'),
            cleanup.index('rm -rf "$paste_snap_dir"'),
        )
        self.assertIn('[ -f "${paste_snap_dir}/manifest.txt" ]', cleanup)
        self.assertIn('[ -f "${paste_snap_dir}/staged-cc" ]', cleanup)

    def test_release_lock_fallback_ln_restore_and_sweep(self) -> None:
        # Round-4 M1: the fallback sequence is mv to .reltrash -> trash
        # token awk -> ln restore branch, in that order, inside
        # release_lock. Reverting the ln restore to the old
        # ``[ ! -e "$1" ]`` + mv restore fails every needle below (the
        # mv-restore needle is asserted absent).
        release = function_body(self.text, "release_lock")
        self.assertLess(
            release.index('mv "$1" "$lock_release_trash"'),
            release.index("awk '{print $2}' \"$lock_release_trash\""),
        )
        self.assertLess(
            release.index("awk '{print $2}' \"$lock_release_trash\""),
            release.index('ln "$lock_release_trash" "$1"'),
        )
        self.assertNotIn('mv "$lock_release_trash" "$1"', release)
        # Unique trash name: sanitized token fragment via mktemp
        # template; the empty-pid "x-$$" collapse is gone.
        self.assertIn("lock_release_token_frag", release)
        self.assertIn('.reltrash-${self_pid_value:-nopid}-${lock_release_token_frag}', release)
        self.assertNotIn("${self_pid_value:-x}-$$", release)
        self.assertIn("100", release)
        self.assertIn('lock_mutex_acquire "$1" 100', release)
        # Sweep: stranded .reltrash-* resolved under the mutex on both
        # primary paths (try_lock before its sample, release_lock).
        sweep = function_body(self.text, "sweep_reltrash")
        self.assertIn(".reltrash-*", sweep)
        self.assertIn('ln "$sweep_trash" "$sweep_lock"', sweep)
        acquire = function_body(self.text, "try_lock")
        self.assertLess(
            acquire.index("sweep_reltrash"),
            acquire.index('cat "$lock_file"'),
        )
        self.assertIn("sweep_reltrash", release)

    def test_round4_lock_probe_and_mount_contracts(self) -> None:
        # try_lock orderings: sample cat between mutex acquire and the
        # takeover mv; placeholder ln after that mv.
        acquire = function_body(self.text, "try_lock")
        self.assertLess(
            acquire.index("lock_mutex_acquire"),
            acquire.index('cat "$lock_file"'),
        )
        self.assertLess(
            acquire.index('cat "$lock_file"'),
            acquire.index('mv "$lock_file" "$lock_trash"'),
        )
        self.assertLess(
            acquire.index('mv "$lock_file" "$lock_trash"'),
            acquire.rindex('ln "$lock_tmp" "$lock_file"'),
        )
        # Mutex steal (round-4 m1): full stat identity sampled BEFORE
        # the decision on both branches and rechecked identical before
        # the move-aside mv. Dropping the dead-pid recheck (reverting
        # to the aged-only stat) fails the sample<mv needle.
        mutex_acquire = function_body(self.text, "lock_mutex_acquire")
        self.assertLess(
            mutex_acquire.index(
                "lock_mutex_stat_sample=\"$(stat -f '%d %i %m' \"$lock_mutex_dir\""
            ),
            mutex_acquire.index('mv "$lock_mutex_dir" "$lock_mutex_trash"'),
        )
        self.assertLess(
            mutex_acquire.index("lock_mutex_stat_recheck"),
            mutex_acquire.index('mv "$lock_mutex_dir" "$lock_mutex_trash"'),
        )
        # Nested acquire fails fast before any mkdir and before the
        # held slot is assigned (round-4 m2).
        self.assertLess(
            mutex_acquire.index('if [ -n "$lock_mutex_held_for" ]; then'),
            mutex_acquire.index('mkdir "$lock_mutex_dir"'),
        )
        # inject: restored|kept-user-copy gate present; registration
        # stays on the retrying poster and the paste signal on its
        # retrying status-capturing twin (never the fast poster).
        inject = function_body(self.text, "inject_text_paste")
        self.assertIn("restored|kept-user-copy", inject)
        self.assertIn(
            'bridge_post_stdin_body "', function_body(self.text, "sync_guest_files")
        )
        self.assertIn('bridge_post_paste_signal "', inject)
        # Retention keyed on pre-clear markers; an invalid shell cc
        # falls back to the AS staged-cc candidate read.
        self.assertIn('[ -f "${paste_snap_dir}/manifest.txt" ]', inject)
        self.assertLess(
            inject.index('cat "${paste_snap_dir}/manifest"'),
            inject.index('cat "${paste_snap_dir}/staged-cc"'),
        )
        # Counter per-source (m8): bump writes a temp outside the
        # .count.* glob namespace and mv's it over the per-source file;
        # the report sums that glob.
        bump = function_body(self.text, "bump_counter")
        self.assertIn(".count.${counter_src", bump)
        self.assertIn(".count-tmp-", bump)
        self.assertIn('mv "$counter_tmp_file" "$counter_file"', bump)
        # report_network is a subshell-form function (``() (``), so
        # search the whole text for its summing glob.
        self.assertIn('"${state_dir}/${counter_name}.count."*', self.text)
        # AS staged-cc atomic write inside the heredoc, before return.
        stage = function_body(self.text, "stage_paste_snapshot")
        self.assertIn(
            'writeToFile:(snapDir & "/staged-cc") atomically:(true)', stage
        )
        self.assertLess(
            stage.index('snapDir & "/staged-cc"'),
            stage.index("return (stagedCc as text)"),
        )
        # Signal trap (round-4): jobs kill AND wait both precede the
        # snap-dir removal, and the pre-clear manifest-preserve branch
        # is present. Reverting either ordering (rm first) or deleting
        # the preserve branch fails these needles.
        cleanup = function_body(self.text, "cleanup_on_signal")
        kill_at = cleanup.index('kill "$job_pid"')
        wait_at = cleanup.index('wait "$job_pid"')
        rm_at = cleanup.index('rm -rf "$paste_snap_dir"')
        self.assertLess(kill_at, wait_at)
        self.assertLess(wait_at, rm_at)
        self.assertIn('[ -f "${paste_snap_dir}/manifest.txt" ]', cleanup)
        # Upload edit-during-transfer (M4): bounded re-PUT loop (one
        # PUT site), remote delete on vanish, stable-only append.
        upload = function_body(self.text, "sync_upload_and_append")
        self.assertIn("sync_upload_tries", upload)
        self.assertEqual(upload.count("bridge_upload_file"), 1)
        self.assertIn("bridge_delete", upload)
        self.assertLess(
            upload.index("sync_upload_stable=1"),
            upload.index("bump_counter sync_uploaded"),
        )
        # Exact timeout probe (M5/m11): files path-set compare via
        # sorted sets, image via probe-temp file_checksum.
        landed = function_body(self.text, "timeout_write_landed")
        self.assertIn("file_checksum", landed)
        self.assertIn("LC_ALL=C sort", landed)
        probe = function_body(self.text, "pasteboard_change_probe")
        self.assertIn("anObj's path()", probe)
        self.assertIn("writeToFile:(item 2 of argv)", probe)
        # `probeData's length()` is a syntax error in AppleScript (the
        # parser chokes on the following line, -2741, live-verified):
        # the probe must use `length of probeData`.
        self.assertIn("length of probeData", probe)
        self.assertNotIn("probeData's length()", probe)
        # FileURL property lists are bookmark data on current macOS and
        # `repeat with` over them dies ("doesn't understand the count
        # message", live-verified): paths come from the legacy
        # filenames type, with readObjectsForClasses as fallback.
        self.assertIn("NSFilenamesPboardType", probe)
        self.assertIn("readObjectsForClasses", probe)
        self.assertNotIn("NSPasteboardTypeFileURL", probe)
        # Stat tuples carry the inode; append never re-stats (m6).
        self.assertIn("'%m %z %i'", function_body(self.text, "local_stat"))
        self.assertNotIn("local_stat", function_body(self.text, "sync_append_state"))
        # Fetch double-failure fallback name carries counter_src (m7).
        self.assertIn(
            '-$folders_tmp_counter-${counter_src:-main}',
            function_body(self.text, "fetch_folders_file"),
        )
        # Wingeom reader pidfile: single starter write from $! after
        # the reader subshell spawn; no interior self-pid write (m3).
        wingeom = function_body(self.text, "maybe_start_wingeom")
        self.assertEqual(wingeom.count('> "$wingeom_reader_pid_file"'), 1)
        self.assertIn(
            'printf \'%s\' "$wingeom_reader_pid" > "$wingeom_reader_pid_file"',
            wingeom,
        )
        self.assertLess(
            wingeom.index(") >/dev/null 2>&1 &"),
            wingeom.index("wingeom_reader_pid=$!"),
        )
        # Every mount-listing grep goes through is_mounted (n3).
        self.assertEqual(self.text.count("mount | grep"), 1)
        # Mount drains (m5): at BOTH sites the sync lock is held across
        # set_root_mode webdav + link_root, released only after publish.
        seg = function_body(self.text, "mount_tick_root")
        try_positions = [
            i for i in range(len(seg)) if seg.startswith("try_sync_lock", i)
        ]
        self.assertEqual(len(try_positions), 2)
        for start in try_positions:
            release_at = seg.index("release_sync_lock", start)
            self.assertLess(start, seg.index('set_root_mode "$1" webdav', start))
            self.assertLess(
                seg.index('set_root_mode "$1" webdav', start), release_at
            )
            self.assertLess(
                seg.index('link_root "$1" "$mount_node"', start), release_at
            )

    def test_mount_tick_root_drain_order_and_backoff(self) -> None:
        seg = function_body(self.text, "mount_tick_root")
        # Drain order: acquire, sync, release — for both drain sites.
        self.assertLess(seg.index("try_sync_lock"), seg.index("sync_one_root"))
        self.assertLess(seg.index("sync_one_root"), seg.index("release_sync_lock"))
        self.assertEqual(seg.count("try_sync_lock"), seg.count("release_sync_lock"))
        # Five-minute mount-retry backoff and two-strike teardown.
        self.assertIn("-lt 300", seg)
        self.assertIn("-ge 2", seg)

    def test_url_encode_path_sites(self) -> None:
        self.assertIn("/clipboard/bytes/${meta_id}/$(url_encode_path", self.text)
        self.assertIn("/files/$(url_encode_path", self.text)
        self.assertGreaterEqual(
            self.text.count('enc_rel="$(url_encode_path "$rel")"'), 2
        )

    def test_files_apply_counter_order(self) -> None:
        # Scoped to apply_typed_from_host: the policy helpers carry
        # their own `files)`/`image)` case branches at the same indent.
        apply = function_body(self.text, "apply_typed_from_host")
        start = apply.index("\n    files)")
        end = apply.index("\n    image)", start)
        seg = apply[start:end]
        # host_last_id is recorded before the ack, and the ack precedes
        # the applied-counter bump.
        self.assertLess(
            seg.index('> "$host_last_id_file"'), seg.index('post_ack "$meta_id"')
        )
        self.assertLess(
            seg.index('post_ack "$meta_id"'),
            seg.index("bump_counter typed_files_applied"),
        )

    def test_shellcheck_if_available(self) -> None:
        shellcheck = shutil.which("shellcheck")
        if shellcheck is None:
            self.skipTest("shellcheck not available")
        result = subprocess.run(
            [shellcheck, "-s", "sh", "--severity=error", str(SCRIPT)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_plist_contract(self) -> None:
        plist = (
            ROOT / "guest-agent" / "reims-clip-agent.plist"
        ).read_text(encoding="utf-8")
        self.assertIn("/bin/sh", plist)
        self.assertIn("KeepAlive", plist)

    def test_wingeom_agent_pid_contract(self) -> None:
        swift = (ROOT / "guest-agent" / "wingeom.swift").read_text(
            encoding="utf-8"
        )
        self.assertIn("REIMS_AGENT_PID", swift)
        self.assertIn("kill(agentPid, 0)", swift)
        body = function_body(self.text, "maybe_start_wingeom")
        self.assertIn('REIMS_AGENT_PID="$$"', body)

    def test_overlay_lifecycle_contract(self) -> None:
        swift = (ROOT / "guest-agent" / "overlayd.swift").read_text(
            encoding="utf-8"
        )
        # Orphan bound and panel shape mirror wingeom + the O1 design:
        # nonactivating NSPanel over a hudWindow visual-effect view.
        self.assertIn("REIMS_AGENT_PID", swift)
        self.assertIn("kill(agentPid, 0)", swift)
        self.assertIn("getppid() == 1", swift)
        self.assertIn("OverlayPanel: NSPanel", swift)
        self.assertIn("NSVisualEffectView", swift)
        self.assertIn(".hudWindow", swift)
        self.assertIn("overlay-state.json", swift)
        self.assertIn("overlay-action.txt", swift)
        self.assertIn("ReimsShare", swift)
        # Cancel is wired: the button starts disabled and is enabled
        # only while the agent reports an active transfer; clicking
        # writes the action token the agent's poll loop consumes.
        self.assertIn('writeAction("cancel")', swift)
        self.assertIn("cancelButton.isEnabled = false", swift)
        self.assertIn("cancelButton.isEnabled = visible", swift)
        self.assertIn("Transfer now", swift)
        self.assertIn("NSProgressIndicator", swift)
        self.assertIn('root["transfer"]', swift)
        self.assertIn('stringValue(event, "stage")', swift)
        body = function_body(self.text, "maybe_start_overlay")
        self.assertIn('[ -x "$overlay_bin" ]', body)
        self.assertIn('REIMS_AGENT_PID="$$"', body)
        self.assertIn('"$overlay_bin"', body)
        # Pidfile written exactly once, synchronously from $!.
        self.assertEqual(body.count('> "$overlay_pid_file"'), 1)
        self.assertIn(
            'printf \'%s\' "$overlay_pid" > "$overlay_pid_file"', body
        )
        self.assertLess(
            body.index("overlay_pid=$!"),
            body.index('printf \'%s\' "$overlay_pid"'),
        )
        alive = function_body(self.text, "overlay_alive")
        self.assertIn('kill -0 "$overlay_pid"', alive)
        self.assertIn('ps -ww -p "$overlay_pid" -o command=', alive)
        self.assertIn('[ "$overlay_cmd" = "$overlay_bin" ]', alive)
        # Started from the same 15-tick cadence as wingeom, before any
        # clipboard work of that tick.
        loop = self.text[self.text.index("\nwhile true; do") :]
        self.assertIn("maybe_start_overlay || true", loop)
        self.assertLess(
            loop.index("maybe_start_wingeom || true"),
            loop.index("maybe_start_overlay || true"),
        )
        self.assertLess(
            loop.index("maybe_start_overlay || true"),
            loop.index("sync_guest_typed || true"),
        )

    def test_overlay_state_channel_contract(self) -> None:
        for needle in (
            'overlay_bin="${state_dir}/overlayd"',
            'overlay_pid_file="${state_dir}/overlayd.pid"',
            'overlay_state_file="${state_dir}/overlay-state.json"',
            'overlay_action_file="${state_dir}/overlay-action.txt"',
            'overlay_events_file="${state_dir}/overlay-events.jsonl"',
        ):
            self.assertIn(needle, self.text)
        write = function_body(self.text, "overlay_write_state")
        # Atomic publish: temp sibling (never the summed glob kinds),
        # printf into it, then a single mv over the state file.
        self.assertIn('.tmp-$$', write)
        self.assertIn('mv "$ow_state_tmp" "$overlay_state_file"', write)
        self.assertLess(
            write.index('> "$ow_state_tmp"'),
            write.index('mv "$ow_state_tmp" "$overlay_state_file"'),
        )
        # Schema v1 fields the helper decodes.
        self.assertIn('"v":1', write)
        self.assertIn("date +%s", write)
        self.assertIn("json_escape", write)
        for counter in (
            "guest_files_uploaded",
            "guest_files_failed",
            "typed_files_applied",
            "typed_files_failed",
            "typed_image_applied",
            "typed_image_failed",
        ):
            self.assertIn(counter, write)
        self.assertIn("tail -n 5", write)
        note = function_body(self.text, "overlay_note_event")
        self.assertIn("json_escape", note)
        self.assertIn('>> "$overlay_events_file"', note)
        self.assertIn("tail -n 30", note)
        consume = function_body(self.text, "overlay_consume_action")
        self.assertIn('rm -f "$overlay_action_file"', consume)
        # Both channel calls run every tick (heartbeat even in idle),
        # at the end of the tick after the clipboard work.
        loop = self.text[self.text.index("\nwhile true; do") :]
        self.assertIn("overlay_consume_action || true", loop)
        self.assertIn("overlay_write_state || true", loop)
        self.assertLess(
            loop.index("type_queued_input || true"),
            loop.index("overlay_write_state || true"),
        )

    def test_overlay_conf_contract(self) -> None:
        # O4: overlay.conf path, create-with-defaults generation in
        # the agent (never overwriting) and in the install script,
        # and the helper-side config/screen/reduce-motion machinery.
        self.assertIn(
            'overlay_conf_file="${state_dir}/overlay.conf"', self.text
        )
        ensure = function_body(self.text, "overlay_ensure_conf")
        self.assertIn('[ -f "$overlay_conf_file" ]', ensure)
        for line in (
            "position=top-right",
            "autohide_secs=6",
            "clickthrough=0",
            "show_on_start=1",
        ):
            self.assertIn(line, ensure)
        # Publish is a hardlink of the temp: ln refuses to replace
        # an existing destination, and nothing writes the conf path
        # directly.
        self.assertIn('ln "$oec_tmp_file" "$overlay_conf_file"', ensure)
        self.assertIn('oec_tmp_file="${overlay_conf_file}.tmp-$$"', ensure)
        self.assertNotIn('> "$overlay_conf_file"', ensure)
        # Generation runs before the executable check in the starter
        # that the main loop calls on the 15-tick cadence (tick 1
        # included), so the file exists before the helper first
        # reads it and a deleted file is recreated with defaults.
        start = function_body(self.text, "maybe_start_overlay")
        self.assertLess(
            start.index("overlay_ensure_conf || true"),
            start.index('[ -x "$overlay_bin" ]'),
        )
        # The install script generates the same defaults up front,
        # also create-if-absent.
        vm_text = (ROOT / "crates" / "app" / "src" / "vm.rs").read_text(
            encoding="utf-8"
        )
        self.assertIn(
            '[ -f \\"$HOME/.local/share/reims/overlay.conf\\" ]', vm_text
        )
        for fragment in (
            "position=top-right",
            "autohide_secs=6",
            "clickthrough=0",
            "show_on_start=1",
        ):
            self.assertIn(fragment, vm_text)
        # Helper side: mtime-gated reload, all four keys with their
        # positions, autohide semantics, clickthrough carve-out for
        # the buttons, frontmost-window screen choice with the
        # NSScreen.main fallback, and Reduce Motion handling.
        swift = (ROOT / "guest-agent" / "overlayd.swift").read_text(
            encoding="utf-8"
        )
        for needle in (
            "overlay.conf",
            "func reloadConfIfChanged()",
            "modificationDate",
            "func parseConf(_ text: String)",
            "top-right",
            "top-left",
            "bottom-right",
            "bottom-left",
            "autohide_secs",
            "conf.autohideSecs > 0",
            "timeIntervalSince(lastEventChange) > conf.autohideSecs",
            "clickthrough",
            "ignoresMouseEvents",
            "mouseOverClickableButton",
            "NSEvent.mouseLocation",
            "convertToScreen",
            "show_on_start",
            "if conf.showOnStart",
            "func targetScreen()",
            "CGWindowListCopyWindowInfo",
            "kCGWindowLayer",
            "frontmostApplication",
            "CGMainDisplayID()",
            "NSScreen.main",
            "com.apple.universalaccess",
            '"reduceMotion"',
            "func reduceMotionEnabled()",
            "panel.animator().alphaValue",
        ):
            self.assertIn(needle, swift, needle)
        # Defaults pinned in the helper struct match the generated
        # file (top-right / 6 s / interactive / shown at start).
        self.assertIn('var position = "top-right"', swift)
        self.assertIn("var autohideSecs = 6.0", swift)
        self.assertIn("var clickthrough = false", swift)
        self.assertIn("var showOnStart = true", swift)

    def test_guest_files_counters_events_and_report(self) -> None:
        files = function_body(self.text, "sync_guest_files")
        reject = function_body(self.text, "guest_note_reject")
        # Success bumps once per uploaded file (inside the per-file
        # loop); every failure/reject path funnels through
        # guest_note_reject, which owns the failed bump + last-error.
        self.assertEqual(files.count("bump_counter guest_files_uploaded"), 1)
        self.assertIn("bump_counter guest_files_failed", reject)
        self.assertIn('overlay_last_error="$3"', reject)
        self.assertIn('overlay_note_event g2h files "$1" "$2" failed "$3" done', reject)
        # Retry records stay exactly at the two transient failures
        # (portal upload, then registration).
        self.assertEqual(files.count("record_retry_after"), 2)
        self.assertLess(
            files.index("clear_retry_record"),
            files.index("bump_counter guest_files_uploaded"),
        )
        # Visible reason codes for every formerly silent return.
        for tag in (
            "policy-files-off",
            "is-dir",
            "missing",
            "bad-name",
            "too-many-files",
            "too-large",
            "upload-failed",
            "register-failed",
            "cancelled",
        ):
            self.assertIn(tag, files, f"missing reject tag {tag}")
        # Stage events: started at batch start, progress per file,
        # done at registration.
        self.assertIn(
            'overlay_note_event g2h files "$gu_first_upload_base" '
            '"$gu_upload_bytes" ok "" started',
            files,
        )
        self.assertIn(
            'overlay_note_event g2h files "$gu_base" "$gu_size" ok "" progress',
            files,
        )
        self.assertIn(
            'overlay_note_event g2h files "$gu_first_upload_base" '
            '"$gu_upload_bytes" ok "" done',
            files,
        )
        # No name-charset silent filter remains; unicode-capable name
        # validation lives in its own helper and is consulted
        # per file.
        self.assertNotIn("[!A-Za-z0-9._", files)
        self.assertIn("guest_clip_name_ok", files)
        clip_ok = function_body(self.text, "guest_clip_name_ok")
        self.assertIn("255", clip_ok)
        self.assertIn("perl", clip_ok)
        # Both counters ride the existing network report sums.
        report_at = self.text.index("report_network() (")
        report_seg = self.text[
            report_at : self.text.index("# --- Outcome counters", report_at)
        ]
        self.assertIn("guest_files_uploaded", report_seg)
        self.assertIn("guest_files_failed", report_seg)

    # The deliberate single-file decision (docs/ARCHITECTURE.md,
    # "Architecture boundaries"): one served /files download renamed
    # into place (.tmp + mv) before the plist reload, and one 1s loop
    # whose ordering is the synchronization. Splitting into sourced
    # modules must update prepare_guest_agent, the generated install,
    # and this ratchet together -- never silently.
    SECTION_TITLES = (
        "Signal cleanup and small validators",
        "Pid/token identity, retry-after records and bounded runners",
        "Wingeom liveness and bounded pasteboard text",
        "Bridge HTTP helpers (only curl sites) and network report",
        "Outcome counters, percent-decoding and acks",
        "Typed clipboard: probe, host apply and guest files/image/text sync",
        "Shared-folder roots: canonical symlink -> mount node | sync dir",
        "Hardlink file locks, mkdir mutex and sync-lock handle",
        "Mount tick: probe, flip roots and drain sync dirs",
        "HTTP share sync fallback",
        "Staged paste snapshot, restore and queued typing",
        "Frontmost report and wingeom lifecycle",
        "Overlayd state channel and lifecycle",
        "Main loop: the 1s tick and its ordering contract",
    )

    def test_section_banners_match_header_toc(self) -> None:
        banners = re.findall(r"(?m)^# --- (.+?) -{3,}\s*$", self.text)
        self.assertEqual(banners, list(self.SECTION_TITLES))
        header = self.text.split('mkdir -p "$state_dir"', 1)[0]
        for title in self.SECTION_TITLES:
            self.assertIn(title, header, f"TOC row missing for {title!r}")
        last_banner_at = self.text.index(
            "# --- Main loop: the 1s tick and its ordering contract"
        )
        self.assertLess(last_banner_at, self.text.index("\nwhile true; do"))

    def test_single_file_deployment_contract(self) -> None:
        served_shell = sorted(
            p.name for p in (ROOT / "guest-agent").glob("*.sh")
        )
        self.assertEqual(served_shell, ["clip-agent.sh"])
        vm_text = (ROOT / "crates" / "app" / "src" / "vm.rs").read_text(
            encoding="utf-8"
        )
        self.assertIn("$base/files/clip-agent.sh", vm_text)
        self.assertIn(
            r'mv \"$HOME/.local/bin/reims-clip-agent.sh.tmp\" '
            r'\"$HOME/.local/bin/reims-clip-agent.sh\"',
            vm_text,
        )
        # The overlayd helper ships exactly like wingeom (pinned here
        # rather than in flow_tests.rs, which sits at the 2800-line
        # architecture ratchet): source embedded, written into share/,
        # prebuilt binary downloaded first, swiftc fallback behind it.
        self.assertIn("GUEST_OVERLAYD_SOURCE", vm_text)
        self.assertIn('("overlayd.swift", overlayd.as_str())', vm_text)
        self.assertIn("$base/files/overlayd.swift", vm_text)
        self.assertIn(r'$base/files/overlayd\"', vm_text)
        self.assertIn(
            r'swiftc -O \"$HOME/.local/share/reims/overlayd.swift\"',
            vm_text,
        )


class GuestAgentStubExecutionTests(unittest.TestCase):
    """Executable stub harness (S4h style) for the bounded-runner chain.

    The contract tests above only grep ``clip-agent.sh`` for shapes. The
    guest-only -1728 bug (``run_osascript_bounded`` dropping ``"$@"``, so
    every argv script died with "Can't get item 1 of {}") passed the grep
    for as long as it existed and was caught only on real hardware. These
    tests instead extract the real function definitions verbatim into a
    temp harness script, shadow ``osascript`` with a stub shell script in
    ``PATH``, and execute them under a local POSIX sh. The stub records
    its argv and stdin to files in the harness working directory, which
    the Python side then asserts on byte-for-byte.
    """

    # Stub that succeeds: records argv/stdin, prints a known stdout line.
    _OK_STUB = (
        "#!/bin/sh\n"
        "printf '%s\\n' \"$@\" > argv.txt\n"
        "cat > stdin.txt\n"
        "printf 'stub-out\\n'\n"
    )
    # Stub that fails the way a broken stage does: no stdout, rc 3.
    _FAILING_STUB = (
        "#!/bin/sh\n"
        "printf '%s\\n' \"$@\" > argv.txt\n"
        "cat > stdin.txt\n"
        "printf 'stage boom\\n' >&2\n"
        "exit 3\n"
    )

    @classmethod
    def setUpClass(cls) -> None:
        cls.text = SCRIPT.read_text(encoding="utf-8")
        cls.sh = _find_posix_sh()

    def setUp(self) -> None:
        if self.sh is None:
            self.skipTest("no POSIX sh available for the stub harness")

    def _execute(
        self, td: Path, stub_body: str, harness: str
    ) -> subprocess.CompletedProcess[str]:
        bindir = td / "bin"
        bindir.mkdir(parents=True, exist_ok=True)
        stub = bindir / "osascript"
        stub.write_bytes(stub_body.encode("utf-8"))
        try:
            os.chmod(stub, 0o755)
        except OSError:
            pass  # Git/MSYS sh runs the stub regardless of the mode bit.
        harness_path = td / "harness.sh"
        harness_path.write_bytes(harness.encode("utf-8"))
        return subprocess.run(
            [self.sh, _msys_path(harness_path)],
            cwd=str(td),
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )

    def _execute_with_stubs(
        self,
        td: Path,
        stubs: dict[str, str],
        harness: str,
    ) -> subprocess.CompletedProcess[str]:
        """Like _execute but installs several PATH stubs (curl/stat/…)."""
        bindir = td / "bin"
        bindir.mkdir(parents=True, exist_ok=True)
        for name, body in stubs.items():
            stub = bindir / name
            stub.write_bytes(body.encode("utf-8"))
            try:
                os.chmod(stub, 0o755)
            except OSError:
                pass  # Git/MSYS sh runs the stub regardless of the mode bit.
        harness_path = td / "harness.sh"
        harness_path.write_bytes(harness.encode("utf-8"))
        return subprocess.run(
            [self.sh, _msys_path(harness_path)],
            cwd=str(td),
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )

    def _functions(self, *names: str) -> str:
        return "\n".join(function_source(self.text, name) for name in names)

    def test_osascript_argv_passthrough_with_stub(self) -> None:
        # Regression test for the -1728 bug: argv placed after the "-"
        # stdin script must reach osascript intact, including arguments
        # containing spaces. If run_osascript_bounded ever drops "$@" (or
        # splits it), the stub sees only ["-"] (or more, mis-split, lines)
        # and the stdin script check catches a lost heredoc too.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            harness = self._functions(
                "stage_stdin_to_file", "run_osascript_bounded", "run_bounded"
            )
            harness += f'\nPATH="{_msys_path(td / "bin")}:$PATH"\n'
            harness += (
                'run_osascript_bounded 5 out.txt err.txt "text path.txt" '
                '"snap dir" <<\'APPLESCRIPT\'\n'
                "-- stub-marker-argv-passthrough\n"
                "on run argv\n"
                "end run\n"
                "APPLESCRIPT\n"
                'echo "rc=$?"\n'
            )
            result = self._execute(td, self._OK_STUB, harness)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("rc=0", result.stdout.splitlines())
            argv = (td / "argv.txt").read_text(encoding="utf-8").splitlines()
            self.assertEqual(argv, ["-", "text path.txt", "snap dir"])
            stdin_script = (td / "stdin.txt").read_text(encoding="utf-8")
            self.assertIn("stub-marker-argv-passthrough", stdin_script)
            self.assertIn("on run argv", stdin_script)
            self.assertEqual(
                (td / "out.txt").read_text(encoding="utf-8"), "stub-out\n"
            )

    def _stage_failure_harness(
        self, td: Path, *, via_typed_input: bool
    ) -> str:
        # Real inject chain with every external call stubbed: the paste
        # signal (bridge_post_paste_signal) only records a marker file,
        # restore/quarantine never run in the fresh-snapshot scenario but
        # are defined so a stray call cannot degrade to "command not
        # found", and (for the typed-input variant) the drain download is
        # a stub writing one base64 line. The stub osascript always fails,
        # so stage_paste_snapshot returns rc 3 with empty stdout.
        state = _msys_path(td / "state")
        names = [
            "stage_stdin_to_file",
            "run_osascript_bounded",
            "run_bounded",
            "read_number_file",
            "bump_counter",
            "set_input_last_error",
            "stage_paste_snapshot",
            "inject_text_paste",
        ]
        if via_typed_input:
            names.append("type_queued_input")
        harness = self._functions(*names)
        harness += (
            f'\nPATH="{_msys_path(td / "bin")}:$PATH"\n'
            f'state_dir="{state}"\n'
            'input_type_tmp_file="$state_dir/input-type.txt"\n'
            'paste_snap_dir="$state_dir/paste-snap"\n'
            'input_last_error_file="$state_dir/input-last-error"\n'
            'paste_signal_status_file="$state_dir/paste-signal.status"\n'
            'osa_out_file="$state_dir/osascript.out"\n'
            'osa_err_file="$state_dir/osascript.err"\n'
            'input_drain_tmp_file="$state_dir/input-drain.txt"\n'
            'paste_seq_file="$state_dir/paste-seq.count"\n'
            'url="http://stub.invalid:9"\n'
            'counter_src="main"\n'
            'input_last_error=""\n'
            "printf 'seed text' > \"$input_type_tmp_file\"\n"
            "bridge_post_paste_signal() { printf '%s' \"$1\" > signal.txt; "
            "cat >/dev/null; printf '200' > \"$paste_signal_status_file\"; "
            "return 0; }\n"
            "restore_paste_snapshot() { printf 'restore\\n' >> "
            "restore-calls.txt; return 1; }\n"
            "quarantine_wedged_paste_snap() { return 0; }\n"
        )
        if via_typed_input:
            drain_b64 = base64.b64encode(b"hello typed text").decode("ascii")
            harness += (
                "bridge_download_fast() { printf '%s\\n' "
                f"'{drain_b64}' > \"$2\"; return 0; }}\n"
                "type_queued_input\n"
                'echo "tqi_rc=$?"\n'
            )
        else:
            harness += 'inject_text_paste 7\necho "inject_rc=$?"\n'
        return harness

    def test_inject_stage_failure_never_signals_and_leaves_no_staged_cc(
        self,
    ) -> None:
        # Stage falls (stub osascript rc 3, empty stdout): inject must
        # return nonzero, tag the failure "stage-failed", never call the
        # /input/paste signal, and leave no staged-cc (nor the snap dir:
        # with no pre-clear markers the pasteboard was untouched, so the
        # dir is removed). Note inject itself does NOT bump input_failed
        # on this path -- the bump belongs to type_queued_input after its
        # keystroke fallback also fails (next test), so it is not asserted
        # here.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            (td / "state").mkdir()
            harness = self._stage_failure_harness(td, via_typed_input=False)
            result = self._execute(td, self._FAILING_STUB, harness)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("inject_rc=1", result.stdout.splitlines())
            state = td / "state"
            self.assertEqual(
                (state / "input-last-error").read_text(encoding="utf-8"),
                "stage-failed",
            )
            self.assertFalse((td / "signal.txt").exists())
            self.assertFalse((state / "paste-snap" / "staged-cc").exists())
            self.assertFalse((state / "paste-snap").exists())
            # The stage call itself reached the stub with its argv

            # (text tmp file + snap dir) after the "-" script marker.
            argv = (td / "argv.txt").read_text(encoding="utf-8").splitlines()
            self.assertEqual(argv[0], "-")
            self.assertTrue(argv[1].endswith("input-type.txt"), argv)
            self.assertTrue(argv[2].endswith("paste-snap"), argv)

    def test_typed_input_stage_failure_bumps_input_failed_without_signal(
        self,
    ) -> None:
        # Same failing stage, driven through the real caller: inject
        # fails -> keystroke fallback runs (the same stub osascript fails
        # it) -> type_queued_input bumps input_failed exactly once and
        # tags keystroke-failed. The paste signal is still never called
        # and no staged-cc survives.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            (td / "state").mkdir()
            harness = self._stage_failure_harness(td, via_typed_input=True)
            result = self._execute(td, self._FAILING_STUB, harness)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("tqi_rc=0", result.stdout.splitlines())
            state = td / "state"
            self.assertEqual(
                (state / "input_failed.count.main")
                .read_text(encoding="utf-8")
                .strip(),
                "1",
            )
            self.assertFalse((state / "input_typed.count.main").exists())
            self.assertEqual(
                (state / "input-last-error").read_text(encoding="utf-8"),
                "keystroke-failed",
            )
            self.assertFalse((td / "signal.txt").exists())
            self.assertFalse((state / "paste-snap" / "staged-cc").exists())
            self.assertFalse((state / "paste-snap").exists())

    def test_overlay_state_and_events_roundtrip(self) -> None:
        # The real overlay_note_event + overlay_write_state functions,
        # extracted verbatim, with is_mounted stubbed off (share not
        # mounted here) and seeded per-source counter files. The
        # published snapshot must parse as JSON with the v1 fields,
        # summed counters (legacy + per-source), the last events in
        # order, and no temp leftovers from the atomic publish.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            state = td / "state"
            state.mkdir()
            harness = self._functions(
                "json_escape",
                "read_number_file",
                "overlay_counter_sum",
                "overlay_transfer_set",
                "overlay_transfer_clear",
                "overlay_note_event",
                "overlay_write_state",
            )
            harness += (
                "is_mounted() { return 1; }\n"
                f'state_dir="{_msys_path(state)}"\n'
                'overlay_state_file="$state_dir/overlay-state.json"\n'
                'overlay_events_file="$state_dir/overlay-events.jsonl"\n'
                'overlay_action_file="$state_dir/overlay-action.txt"\n'
                'clip_enabled=1\n'
                'clip_direction="bidirectional"\n'
                'clip_sync_text=1\n'
                'clip_sync_files=0\n'
                'clip_sync_images=1\n'
                'lp_status="200"\n'
                'overlay_last_error="upload-failed"\n'
                'overlay_transfer_active=0\n'
                'overlay_transfer_dir=""\n'
                'overlay_transfer_kind=""\n'
                'overlay_transfer_name=""\n'
                'overlay_transfer_index=0\n'
                'overlay_transfer_count=0\n'
                'overlay_transfer_bytes=0\n'
                'overlay_transfer_total=0\n'
                "printf '7' > \"$state_dir/guest_files_uploaded.count.main\"\n"
                "printf '1' > \"$state_dir/guest_files_uploaded.count\"\n"
                "printf '2' > \"$state_dir/guest_files_failed.count.sync\"\n"
                "printf '3' > \"$state_dir/typed_files_applied.count.main\"\n"
                "overlay_note_event g2h files 'we\"ird\\name (1).pdf' 42 ok \"\"\n"
                'overlay_note_event h2g image image 2048 ok ""\n'
                'overlay_note_event g2h text "" 5 failed upload-failed\n'
                'overlay_note_event h2g files "отчёт.pdf" 100 ok "" started\n'
                "overlay_transfer_set h2g files 'we\"ird\\name (1).pdf' 2 3 512 2048\n"
                "overlay_write_state\n"
                'cp "$overlay_state_file" "$state_dir/state-active.json"\n'
                "overlay_transfer_clear\n"
                "overlay_write_state\n"
                'echo "write_rc=$?"\n'
            )
            result = self._execute(td, self._OK_STUB, harness)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("write_rc=0", result.stdout.splitlines())
            data = json.loads(
                (state / "overlay-state.json").read_text(encoding="utf-8")
            )
            self.assertEqual(data["v"], 1)
            self.assertIsInstance(data["ts"], int)
            self.assertGreater(data["ts"], 0)
            self.assertIsInstance(data["agent_pid"], int)
            self.assertGreater(data["agent_pid"], 0)
            self.assertEqual(data["lp_status"], "200")
            self.assertEqual(data["clip_enabled"], 1)
            self.assertEqual(data["clip_direction"], "bidirectional")
            self.assertEqual(data["clip_text"], 1)
            self.assertEqual(data["clip_files"], 0)
            self.assertEqual(data["clip_images"], 1)
            self.assertEqual(data["share_mounted"], 0)
            self.assertEqual(data["last_error"], "upload-failed")
            self.assertEqual(
                data["counters"],
                {
                    "guest_files_uploaded": 8,
                    "guest_files_failed": 2,
                    "typed_files_applied": 3,
                    "typed_files_failed": 0,
                    "typed_image_applied": 0,
                    "typed_image_failed": 0,
                },
            )
            # Idle after clear: transfer is null (additive v1 field).
            self.assertIsNone(data["transfer"])
            # The mid-transfer snapshot carries the transfer object
            # with the file's byte progress; names JSON-escape.
            active = json.loads(
                (state / "state-active.json").read_text(encoding="utf-8")
            )
            self.assertEqual(
                active["transfer"],
                {
                    "dir": "h2g",
                    "kind": "files",
                    "name": 'we"ird\\name (1).pdf',
                    "index": 2,
                    "count": 3,
                    "bytes": 512,
                    "total": 2048,
                },
            )
            events = data["events"]
            self.assertEqual(len(events), 4)
            self.assertEqual(events[0]["dir"], "g2h")
            self.assertEqual(events[0]["kind"], "files")
            self.assertEqual(events[0]["name"], 'we"ird\\name (1).pdf')
            self.assertEqual(events[0]["bytes"], 42)
            self.assertEqual(events[0]["result"], "ok")
            self.assertEqual(events[0]["error"], "")
            # Six-arg legacy calls default to the terminal stage.
            self.assertEqual(events[0]["stage"], "done")
            self.assertEqual(events[1]["dir"], "h2g")
            self.assertEqual(events[1]["kind"], "image")
            self.assertEqual(events[1]["bytes"], 2048)
            self.assertEqual(events[2]["kind"], "text")
            self.assertEqual(events[2]["result"], "failed")
            self.assertEqual(events[2]["error"], "upload-failed")
            self.assertEqual(events[3]["name"], "отчёт.pdf")
            self.assertEqual(events[3]["stage"], "started")
            for event in events:
                self.assertGreater(event["ts"], 0)
            # The ring file itself is one JSON object per line.
            lines = (
                (state / "overlay-events.jsonl")
                .read_text(encoding="utf-8")
                .splitlines()
            )
            self.assertEqual(len(lines), 4)
            for line in lines:
                json.loads(line)
            # Atomic publish consumed its temp; the event trim did too.
            leftovers = [
                p.name for p in state.iterdir() if ".tmp-" in p.name
            ]
            self.assertEqual(leftovers, [])

    def test_overlay_ensure_conf_defaults_and_preserves_existing(self) -> None:
        # O4 stub execution: the real overlay_ensure_conf creates
        # overlay.conf with exactly the documented defaults, a
        # second call is a no-op, a user-edited file survives
        # byte-for-byte, and deletion recreates the defaults. The
        # hardlink publish must leave no temp file behind.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            state = td / "state"
            state.mkdir()
            harness = self._functions("overlay_ensure_conf")
            harness += (
                f'state_dir="{_msys_path(state)}"\n'
                'overlay_conf_file="$state_dir/overlay.conf"\n'
                "overlay_ensure_conf\n"
                'echo "first_rc=$?"\n'
                'cp "$overlay_conf_file" "$state_dir/conf-first.txt"\n'
                "overlay_ensure_conf\n"
                'echo "second_rc=$?"\n'
                "printf 'position=bottom-left\\nautohide_secs=0\\n"
                "clickthrough=1\\nshow_on_start=0\\n' "
                '> "$overlay_conf_file"\n'
                "overlay_ensure_conf\n"
                'echo "third_rc=$?"\n'
                'cp "$overlay_conf_file" "$state_dir/conf-custom.txt"\n'
                'rm -f "$overlay_conf_file"\n'
                "overlay_ensure_conf\n"
                'echo "fourth_rc=$?"\n'
            )
            result = self._execute(td, self._OK_STUB, harness)
            self.assertEqual(result.returncode, 0, result.stderr)
            for marker in ("first_rc=0", "second_rc=0", "third_rc=0", "fourth_rc=0"):
                self.assertIn(marker, result.stdout.splitlines(), marker)

            def parse_conf(text: str) -> dict[str, str]:
                parsed = {}
                for line in text.splitlines():
                    line = line.strip()
                    if not line or line.startswith("#"):
                        continue
                    key, _, value = line.partition("=")
                    parsed[key.strip()] = value.strip()
                return parsed

            defaults = {
                "position": "top-right",
                "autohide_secs": "6",
                "clickthrough": "0",
                "show_on_start": "1",
            }
            self.assertEqual(
                parse_conf(
                    (state / "conf-first.txt").read_text(encoding="utf-8")
                ),
                defaults,
            )
            # Recreated after deletion with the same defaults.
            self.assertEqual(
                parse_conf(
                    (state / "overlay.conf").read_text(encoding="utf-8")
                ),
                defaults,
            )
            # The user-edited file was never overwritten.
            self.assertEqual(
                parse_conf(
                    (state / "conf-custom.txt").read_text(encoding="utf-8")
                ),
                {
                    "position": "bottom-left",
                    "autohide_secs": "0",
                    "clickthrough": "1",
                    "show_on_start": "0",
                },
            )
            leftovers = [
                p.name for p in state.iterdir() if ".tmp-" in p.name
            ]
            self.assertEqual(leftovers, [])

    # --- O2/O3 stub execution: guest uploads and host downloads ---------
    #
    # Real sync_guest_files / apply_typed_from_host extracted verbatim,
    # with curl/osascript/stat/pbpaste shadowed in PATH. The curl stub
    # records portal uploads, captures the from-files registration body
    # and answers with a bridge-assigned id (77); with slow.flag present
    # it writes partial bytes (downloads) then sleeps forever so the
    # poll+cancel path must kill it. The stat stub emulates BSD
    # `stat -f %z/%m` via python (the agent targets macOS; GNU stat
    # syntax differs). The osascript stub answers probe calls from
    # probe-out.txt (changeCount + paths per test phase).

    _CURL_STUB = (
        "#!/bin/sh\n"
        'out=""\n'
        'url=""\n'
        'prev=""\n'
        'for a in "$@"; do\n'
        '  if [ "$prev" = "-o" ]; then out="$a"; fi\n'
        '  prev="$a"\n'
        '  url="$a"\n'
        "done\n"
        'case "$url" in\n'
        '  *"/clipboard/from-files"*)\n'
        "    cat > regbody.txt\n"
        "    printf '77' > \"$out\"\n"
        "    exit 0\n"
        "    ;;\n"
        '  *"/clipboard/bytes/"*)\n'
        '    if [ -f slow.flag ]; then printf \'hel\' > "$out"; exec sleep 30; fi\n'
        "    printf 'hello world' > \"$out\"\n"
        "    exit 0\n"
        "    ;;\n"
        '  *"/clipboard/image"*)\n'
        '    if [ -f slow.flag ]; then printf \'PN\' > "$out"; exec sleep 30; fi\n'
        "    printf 'PNGDATA!' > \"$out\"\n"
        "    exit 0\n"
        "    ;;\n"
        '  *"/files/"*)\n'
        "    printf '%s\\n' \"$url\" >> uploads.log\n"
        "    if [ -f slow.flag ]; then exec sleep 30; fi\n"
        "    exit 0\n"
        "    ;;\n"
        '  *"/clipboard/ack"*)\n'
        "    cat >/dev/null\n"
        "    exit 0\n"
        "    ;;\n"
        "esac\n"
        "exit 0\n"
    )

    _PROBE_OSASCRIPT_STUB = (
        "#!/bin/sh\n"
        "cat >/dev/null\n"
        "cat probe-out.txt\n"
    )

    _APPLY_OSASCRIPT_STUB = (
        "#!/bin/sh\n"
        "script_text=$(cat)\n"
        "printf '%s\\n---\\n' \"$script_text\" >> scripts.log\n"
        'case "$script_text" in\n'
        "  *writeObjects*) printf 'ok\\n' ;;\n"
        "  *propertyListForType*)\n"
        "    printf '99\\n'\n"
        '    for a in "$@"; do\n'
        "      case \"$a\" in\n"
        "        -|files|image) ;;\n"
        "        *) printf '%s\\n' \"$a\" ;;\n"
        "      esac\n"
        "    done\n"
        "    ;;\n"
        "  *) printf '99\\n' ;;\n"
        "esac\n"
        "exit 0\n"
    )

    _STAT_STUB = (
        "#!/bin/sh\n"
        "code='\n"
        "import os,sys\n"
        "args=sys.argv[1:]\n"
        "path=args[2]\n"
        "st=os.stat(path)\n"
        "fmt=args[1]\n"
        'out=fmt.replace("%z",str(st.st_size)).replace("%m",str(int(st.st_mtime))).replace("%i",str(st.st_ino)).replace("%N",path).replace("%d","1")\n'
        'sys.stdout.write(out+"\\n")\n'
        "'\n"
        # Prefer a python that actually runs: on Git-for-Windows
        # `python3` may resolve to the WindowsApps execution-alias
        # stub (exits nonzero printing nothing to stdout), while
        # `python` is the real interpreter. Probe with a trivial
        # import so a broken alias falls through to the next name.
        "if command -v python >/dev/null 2>&1 && python -c 'import os,sys' 2>/dev/null; then exec python -c \"$code\" \"$@\"; fi\n"
        "exec python3 -c \"$code\" \"$@\"\n"
    )

    _PBPASTE_STUB = "#!/bin/sh\nexit 0\n"

    def _common_globals(self, td: Path, home: Path) -> str:
        state = _msys_path(td / "state")
        return (
            f'PATH="{_msys_path(td / "bin")}:$PATH"\n'
            f'state_dir="{state}"\n'
            f'HOME="{_msys_path(home)}"\n'
            'overlay_state_file="$state_dir/overlay-state.json"\n'
            'overlay_events_file="$state_dir/overlay-events.jsonl"\n'
            'overlay_action_file="$state_dir/overlay-action.txt"\n'
            'guest_files_hash_file="$state_dir/clipboard-guest-files.hash"\n'
            'guest_files_retry_file="$state_dir/clipboard-guest-files.retry"\n'
            'guest_files_reject_file="$state_dir/clipboard-guest-files.reject"\n'
            'guest_counter_file="$state_dir/clipboard-guest-counter"\n'
            'host_last_id_file="$state_dir/clipboard-host-last-id"\n'
            'host_cancelled_file="$state_dir/clipboard-host-cancelled"\n'
            'host_retry_file="$state_dir/clipboard-host-retry"\n'
            'guest_files_list_file="$state_dir/clipboard-guest-files.list"\n'
            'file_names_tmp_file="$state_dir/clipboard-file-names.txt"\n'
            'file_sizes_tmp_file="$state_dir/clipboard-file-sizes.txt"\n'
            'host_png_tmp_file="$state_dir/clipboard-host.png"\n'
            'pasteboard_probe_tmp_file="$state_dir/pasteboard-probe.bin"\n'
            'guest_image_hash_file="$state_dir/clipboard-guest-image.hash"\n'
            'guest_image_retry_file="$state_dir/clipboard-guest-image.retry"\n'
            'guest_png_tmp_file="$state_dir/clipboard-guest.png"\n'
            'osa_out_file="$state_dir/osascript.out"\n'
            'osa_err_file="$state_dir/osascript.err"\n'
            'clip_detect_tmp_file="$state_dir/clip-types.txt"\n'
            'url="http://stub.invalid:9"\n'
            'token="t"\n'
            'counter_src="main"\n'
            'bridge_bg_pid=""\n'
            'transfer_poll_bytes=0\n'
            'clip_enabled=1\n'
            'clip_direction="bidirectional"\n'
            'clip_sync_text=1\n'
            'clip_sync_files=1\n'
            'clip_sync_images=1\n'
            'lp_status="200"\n'
            'overlay_last_error=""\n'
            'overlay_transfer_active=0\n'
            'overlay_transfer_dir=""\n'
            'overlay_transfer_kind=""\n'
            'overlay_transfer_name=""\n'
            'overlay_transfer_index=0\n'
            'overlay_transfer_count=0\n'
            'overlay_transfer_bytes=0\n'
            'overlay_transfer_total=0\n'
            'last=""\n'
            'seen_text=""\n'
            "is_mounted() { return 1; }\n"
        )

    def _upload_harness(self, td: Path, home: Path) -> str:
        names = [
            "stage_stdin_to_file",
            "run_osascript_bounded",
            "run_bounded",
            "pasteboard_change_probe",
            "sync_guest_typed",
            "sync_guest_files",
            "guest_clip_name_ok",
            "guest_note_reject",
            "json_escape",
            "read_number_file",
            "bump_counter",
            "record_retry_after",
            "retry_backed_off",
            "clear_retry_record",
            "guest_upload_allowed",
            "url_encode_path",
            "overlay_counter_sum",
            "overlay_transfer_set",
            "overlay_transfer_clear",
            "overlay_take_cancel",
            "transfer_wait_bg",
            "overlay_note_event",
            "overlay_write_state",
            "bridge_post_file_bg",
            "bridge_post_stdin_body",
        ]
        return self._functions(*names) + self._common_globals(td, home)

    def _download_harness(self, td: Path, home: Path) -> str:
        names = [
            "stage_stdin_to_file",
            "run_osascript_bounded",
            "run_bounded",
            "pasteboard_change_probe",
            "timeout_write_landed",
            "file_checksum",
            "pbpaste_safe",
            "read_number_file",
            "bump_counter",
            "note_typed_failure",
            "record_retry_after",
            "retry_backed_off",
            "clear_retry_record",
            "retry_gate",
            "host_apply_allowed",
            "json_escape",
            "overlay_counter_sum",
            "overlay_transfer_set",
            "overlay_transfer_clear",
            "overlay_take_cancel",
            "transfer_wait_bg",
            "overlay_note_event",
            "overlay_write_state",
            "bridge_download_bg",
            "bridge_post_stdin_fast",
            "post_ack",
            "prune_old_clipboard_dirs",
            "apply_typed_from_host",
        ]
        harness = self._functions(*names)
        # The real prune walks $HOME with BSD stat formats; the apply
        # outcome under test does not depend on it.
        harness += "prune_old_clipboard_dirs() { :; }\n"
        harness += self._common_globals(td, home)
        harness += 'lp_meta_kind="files"\nlp_meta_id="5"\nlp_meta_size=0\n'
        return harness

    def _counter(self, td: Path, name: str) -> str:
        path = td / "state" / f"{name}.count.main"
        if not path.exists():
            return "0"
        return path.read_text(encoding="utf-8").strip()

    def _events(self, td: Path) -> list[dict]:
        path = td / "state" / "overlay-events.jsonl"
        if not path.exists():
            return []
        return [
            json.loads(line)
            for line in path.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def _uploads(self, td: Path) -> list[str]:
        path = td / "uploads.log"
        if not path.exists():
            return []
        return [
            unquote(line.rsplit("/files/", 1)[1])
            for line in path.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def test_guest_upload_cyrillic_name_and_repeat_copy(self) -> None:
        # O3 regression: a cyrillic name with brackets/spaces used to
        # fall out of the agent's ASCII-charset filter silently. It now
        # uploads percent-encoded to the portal and registers verbatim;
        # the SAME pasteboard content is deduped by changeCount, and a
        # re-copy (new changeCount) uploads again. The bridge-assigned
        # id from the response body (77) lands in host_last_id.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            home = td / "home"
            (td / "state").mkdir(parents=True)
            home.mkdir()
            target = home / "отчёт (1).pdf"
            target.write_bytes(b"hello")
            harness = self._upload_harness(td, home)
            harness += (
                "printf '42\\n%s\\n' \"$HOME/отчёт (1).pdf\" > probe-out.txt\n"
                "sync_guest_typed\n"
                "sync_guest_typed\n"
                "printf '43\\n%s\\n' \"$HOME/отчёт (1).pdf\" > probe-out.txt\n"
                "sync_guest_typed\n"
                'echo "phase=done"\n'
            )
            stubs = {
                "curl": self._CURL_STUB,
                "osascript": self._PROBE_OSASCRIPT_STUB,
                "stat": self._STAT_STUB,
            }
            result = self._execute_with_stubs(td, stubs, harness)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                self._uploads(td),
                ["clip-1-отчёт (1).pdf", "clip-2-отчёт (1).pdf"],
            )
            self.assertEqual(
                (td / "regbody.txt").read_text(encoding="utf-8"),
                "id=2\nname=clip-2-отчёт (1).pdf\n",
            )
            self.assertEqual(self._counter(td, "guest_files_uploaded"), "2")
            self.assertEqual(self._counter(td, "guest_files_failed"), "0")
            self.assertEqual(
                (td / "state" / "clipboard-host-last-id").read_text(
                    encoding="utf-8"
                ),
                "77",
            )
            stages = [
                (e["stage"], e["result"])
                for e in self._events(td)
                if e["dir"] == "g2h" and e["kind"] == "files"
            ]
            self.assertEqual(
                stages,
                [
                    ("started", "ok"),
                    ("progress", "ok"),
                    ("done", "ok"),
                    ("started", "ok"),
                    ("progress", "ok"),
                    ("done", "ok"),
                ],
            )

    def test_guest_upload_multifile_with_folder(self) -> None:
        # Multi-file pasteboards upload EVERY file in one registered
        # payload (not just the first URL); a folder is refused
        # visibly (is-dir) without blocking the rest of the batch.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            home = td / "home"
            (td / "state").mkdir(parents=True)
            home.mkdir()
            (home / "a.txt").write_bytes(b"aaa")
            (home / "b c.txt").write_bytes(b"bbbb")
            (home / "folder").mkdir()
            harness = self._upload_harness(td, home)
            harness += (
                "printf '7\\n%s\\n%s\\n%s\\n' \"$HOME/a.txt\" "
                "\"$HOME/folder\" \"$HOME/b c.txt\" > probe-out.txt\n"
                "sync_guest_typed\n"
                'echo "phase=done"\n'
            )
            stubs = {
                "curl": self._CURL_STUB,
                "osascript": self._PROBE_OSASCRIPT_STUB,
                "stat": self._STAT_STUB,
            }
            result = self._execute_with_stubs(td, stubs, harness)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(self._uploads(td), ["clip-1-a.txt", "clip-1-b c.txt"])
            self.assertEqual(
                (td / "regbody.txt").read_text(encoding="utf-8"),
                "id=1\nname=clip-1-a.txt\nname=clip-1-b c.txt\n",
            )
            self.assertEqual(self._counter(td, "guest_files_uploaded"), "2")
            self.assertEqual(self._counter(td, "guest_files_failed"), "1")
            errors = [e["error"] for e in self._events(td)]
            self.assertIn("is-dir", errors)

    def test_guest_upload_policy_reject_visible_once(self) -> None:
        # Files policy off: ONE policy-files-off event+counter per
        # pasteboard copy (not per tick, not silent), and enabling
        # files afterwards uploads that same copy (sig unstored).
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            home = td / "home"
            (td / "state").mkdir(parents=True)
            home.mkdir()
            (home / "a.txt").write_bytes(b"aaa")
            harness = self._upload_harness(td, home)
            harness += (
                'clip_sync_files=0\n'
                "printf '7\\n%s\\n' \"$HOME/a.txt\" > probe-out.txt\n"
                "sync_guest_typed\n"
                "sync_guest_typed\n"
                'clip_sync_files=1\n'
                "sync_guest_typed\n"
                'echo "phase=done"\n'
            )
            stubs = {
                "curl": self._CURL_STUB,
                "osascript": self._PROBE_OSASCRIPT_STUB,
                "stat": self._STAT_STUB,
            }
            result = self._execute_with_stubs(td, stubs, harness)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(self._uploads(td), ["clip-1-a.txt"])
            self.assertEqual(self._counter(td, "guest_files_failed"), "1")
            self.assertEqual(self._counter(td, "guest_files_uploaded"), "1")
            policy_events = [
                e for e in self._events(td) if e["error"] == "policy-files-off"
            ]
            self.assertEqual(len(policy_events), 1)

    def test_guest_upload_cancel_interrupts(self) -> None:
        # Cancel during a portal upload kills the curl, stores the
        # copy's signature (no unprompted resend of the same copy),
        # bumps guest_files_failed and notes a cancelled event.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            home = td / "home"
            (td / "state").mkdir(parents=True)
            home.mkdir()
            (home / "big.bin").write_bytes(b"x" * 64)
            (td / "slow.flag").write_text("", encoding="utf-8")
            harness = self._upload_harness(td, home)
            harness += (
                "printf 'cancel' > \"$overlay_action_file\"\n"
                "printf '9\\n%s\\n' \"$HOME/big.bin\" > probe-out.txt\n"
                "sync_guest_typed\n"
                "sync_guest_typed\n"
                'echo "phase=done"\n'
            )
            stubs = {
                "curl": self._CURL_STUB,
                "osascript": self._PROBE_OSASCRIPT_STUB,
                "stat": self._STAT_STUB,
            }
            result = self._execute_with_stubs(td, stubs, harness)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            # One attempt only: the second sync deduped by stored sig.
            self.assertEqual(len(self._uploads(td)), 1)
            self.assertEqual(self._counter(td, "guest_files_failed"), "1")
            self.assertEqual(self._counter(td, "guest_files_uploaded"), "0")
            self.assertFalse((td / "regbody.txt").exists())
            self.assertFalse((td / "state" / "clipboard-host-last-id").exists())
            cancelled = [e for e in self._events(td) if e["error"] == "cancelled"]
            self.assertEqual(len(cancelled), 1)
            self.assertEqual(cancelled[0]["result"], "failed")

    def test_host_download_progress_and_size_verified_apply(self) -> None:
        # O2: the .part download is renamed only at the meta size,
        # then applied; started/progress/done events bracket it.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            home = td / "home"
            (td / "state").mkdir(parents=True)
            home.mkdir()
            harness = self._download_harness(td, home)
            harness += (
                "printf 'report.pdf\\n' > \"$file_names_tmp_file\"\n"
                "printf '11\\n' > \"$file_sizes_tmp_file\"\n"
                "apply_typed_from_host\n"
                'echo "phase=done"\n'
            )
            stubs = {
                "curl": self._CURL_STUB,
                "osascript": self._APPLY_OSASCRIPT_STUB,
                "stat": self._STAT_STUB,
                "pbpaste": self._PBPASTE_STUB,
            }
            result = self._execute_with_stubs(td, stubs, harness)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            staged = home / "ReimsClipboard-5" / "report.pdf"
            self.assertEqual(staged.read_bytes(), b"hello world")
            self.assertFalse(staged.with_name("report.pdf.part").exists())
            scripts = (td / "scripts.log").read_text(encoding="utf-8")
            self.assertIn("writeObjects", scripts)
            self.assertEqual(self._counter(td, "typed_files_applied"), "1")
            stages = [
                e["stage"]
                for e in self._events(td)
                if e["dir"] == "h2g" and e["kind"] == "files" and e["result"] == "ok"
            ]
            self.assertEqual(stages, ["started", "progress", "done"])

    def test_host_download_size_mismatch_never_applies(self) -> None:
        # Meta size disagrees with the downloaded bytes: the .part is
        # discarded, nothing reaches the pasteboard, and the failure
        # is counted + evented as download-failed.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            home = td / "home"
            (td / "state").mkdir(parents=True)
            home.mkdir()
            harness = self._download_harness(td, home)
            harness += (
                "printf 'report.pdf\\n' > \"$file_names_tmp_file\"\n"
                "printf '999\\n' > \"$file_sizes_tmp_file\"\n"
                "apply_typed_from_host\n"
                'echo "phase=done"\n'
            )
            stubs = {
                "curl": self._CURL_STUB,
                "osascript": self._APPLY_OSASCRIPT_STUB,
                "stat": self._STAT_STUB,
                "pbpaste": self._PBPASTE_STUB,
            }
            result = self._execute_with_stubs(td, stubs, harness)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertFalse((home / "ReimsClipboard-5" / "report.pdf").exists())
            self.assertFalse(
                (home / "ReimsClipboard-5" / "report.pdf.part").exists()
            )
            scripts_path = td / "scripts.log"
            if scripts_path.exists():
                self.assertNotIn(
                    "writeObjects", scripts_path.read_text(encoding="utf-8")
                )
            self.assertEqual(self._counter(td, "typed_files_failed"), "1")
            errors = [e["error"] for e in self._events(td)]
            self.assertIn("download-failed", errors)

    def test_host_download_cancel_publishes_progress_and_stops(self) -> None:
        # Cancel mid-download: the poll loop published byte progress
        # (transfer object in state: 3 of 999 bytes), the curl dies,
        # nothing is applied, and the payload id is marked cancelled
        # so later ticks do not silently re-download it.
        with tempfile.TemporaryDirectory() as td_raw:
            td = Path(td_raw)
            home = td / "home"
            (td / "state").mkdir(parents=True)
            home.mkdir()
            (td / "slow.flag").write_text("", encoding="utf-8")
            harness = self._download_harness(td, home)
            harness += (
                "printf 'report.pdf\\n' > \"$file_names_tmp_file\"\n"
                "printf '999\\n' > \"$file_sizes_tmp_file\"\n"
                "( sleep 1; printf 'cancel' > \"$overlay_action_file\" ) &\n"
                "cancel_writer=$!\n"
                "apply_typed_from_host\n"
                'wait "$cancel_writer" 2>/dev/null || true\n'
                'echo "phase=done"\n'
            )
            stubs = {
                "curl": self._CURL_STUB,
                "osascript": self._APPLY_OSASCRIPT_STUB,
                "stat": self._STAT_STUB,
                "pbpaste": self._PBPASTE_STUB,
            }
            result = self._execute_with_stubs(td, stubs, harness)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertFalse((home / "ReimsClipboard-5" / "report.pdf").exists())
            self.assertFalse(
                (home / "ReimsClipboard-5" / "report.pdf.part").exists()
            )
            self.assertEqual(self._counter(td, "typed_files_failed"), "1")
            self.assertEqual(
                (td / "state" / "clipboard-host-cancelled").read_text(
                    encoding="utf-8"
                ),
                "5",
            )
            cancelled = [e for e in self._events(td) if e["error"] == "cancelled"]
            self.assertEqual(len(cancelled), 1)
            self.assertEqual(cancelled[0]["result"], "failed")
            state = json.loads(
                (td / "state" / "overlay-state.json").read_text(encoding="utf-8")
            )
            self.assertEqual(
                state["transfer"],
                {
                    "dir": "h2g",
                    "kind": "files",
                    "name": "report.pdf",
                    "index": 1,
                    "count": 1,
                    "bytes": 3,
                    "total": 999,
                },
            )


if __name__ == "__main__":
    unittest.main()
