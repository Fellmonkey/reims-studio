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
* the section-banner TOC in the header matches the banners in the body,
  and the agent stays a single served file (see ``docs/ARCHITECTURE.md``);
* no bashisms sneaked in (`[[ ]]`, arrays, `declare`).

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import re
import shutil
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "guest-agent" / "clip-agent.sh"


def function_body(text: str, name: str) -> str:
    """Text of ``name() { ... }`` (up to the first column-0 closing brace)."""
    start = text.index(f"{name}() {{")
    end = text.index("\n}\n", start)
    return text[start:end]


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
        sh = shutil.which("sh")
        if sh is None:
            for candidate in (
                r"C:\Program Files\Git\bin\sh.exe",
                r"C:\Program Files\Git\usr\bin\sh.exe",
            ):
                if Path(candidate).exists():
                    sh = candidate
                    break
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
            "NSPasteboardTypeFileURL",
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
        # the first longpoll starts at since=0 (immediate 200).
        self.assertIn('clip_enabled=1', self.text)
        self.assertIn('clip_sync_files=1', self.text)
        self.assertIn("lp_since=0", self.text)
        # The meta fetch moved out of apply_typed_from_host into the
        # longpoll snapshot; bytes/image stay fast downloads.
        apply = function_body(self.text, "apply_typed_from_host")
        self.assertIn('meta_kind="$lp_meta_kind"', apply)
        self.assertNotIn('/clipboard/meta" "$meta_tmp_file"', self.text)
        self.assertIn("bridge_download_fast", apply)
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
            files.index("bridge_post_file"),
        )
        self.assertIn("guest_upload_allowed text", loop)
        for kind in ("text", "files", "image"):
            self.assertIn(f"host_apply_allowed {kind}", apply)
        # The combined checks themselves: master switch + direction.
        for name in ("guest_upload_allowed", "host_apply_allowed"):
            body = function_body(self.text, name)
            self.assertIn('"$clip_enabled" = "1"', body)
            self.assertIn("clip_direction", body)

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
        self.assertNotIn("--retry", function_body(self.text, "bridge_post_file"))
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
        failed_at = apply.index("note_typed_failure typed_files_failed")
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
        # Registration stays on the retrying poster; the paste signal
        # uses its retrying twin that also captures the HTTP status
        # (bridge_post_paste_signal, for input_last_error).
        self.assertIn(
            'bridge_post_stdin "', function_body(self.text, "sync_guest_files")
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
            'bridge_post_stdin "', function_body(self.text, "sync_guest_files")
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
        self.assertIn("(aUrl's path())", probe)
        self.assertIn("writeToFile:(item 2 of argv)", probe)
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


if __name__ == "__main__":
    unittest.main()
