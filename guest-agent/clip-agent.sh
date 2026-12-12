#!/bin/sh
# Guest-side clipboard relay for Reims Studio.
# The launcher writes the bridge token into the LaunchAgent before first boot.
#
# POSIX sh only: no arrays, no non-POSIX parameter expansion, and no jq or
# python dependency. Persistent state (last applied typed payload id, the
# guest-to-host file counter, and change hashes) lives under
# ~/.local/share/reims/ so restarts do not re-upload or re-apply payloads.
# Outcome counters (typed clipboard applies, queued typing, mounts) are
# reported back in the network report so the host UI can show whether the
# guarded AppleScript paths actually worked instead of guessing.
#
# Deliberately ONE file (see docs/ARCHITECTURE.md, "Architecture
# boundaries"): the launcher serves this script as a single /files
# download that the guest install renames into place atomically-ish
# (.tmp + mv) before reloading the LaunchAgent, so there is no
# version skew between sourced modules; and the 1s loop at the bottom
# is itself the synchronization mechanism (typed detection before the
# legacy text path, shared last/seen_text markers), which splitting
# files would not decouple. POSIX sh has no types: the substitutes
# are `set -u` with every global pre-initialized and documented
# above, explicit status gating at each call site instead of
# `set -e`, the contract tests in scripts/tests/test_guest_agent.py,
# and CI parse/ShellCheck at error severity.
#
# Section map (definition order; only the main loop at the bottom
# dictates execution order):
#   Signal cleanup and small validators
#   Pid/token identity, retry-after records and bounded runners
#   Wingeom liveness and bounded pasteboard text
#   Bridge HTTP helpers (only curl sites) and network report
#   Outcome counters, percent-decoding and acks
#   Typed clipboard: probe, host apply and guest files/image/text sync
#   Shared-folder roots: canonical symlink -> mount node | sync dir
#   Hardlink file locks, mkdir mutex and sync-lock handle
#   Mount tick: probe, flip roots and drain sync dirs
#   HTTP share sync fallback
#   Staged paste snapshot, restore and queued typing
#   Frontmost report and wingeom lifecycle
#   Overlayd state channel and lifecycle
#   Main loop: the 1s tick and its ordering contract

set -u
umask 077

# Signal cleanup is installed just before the main loop (see the trap
# registration near the bottom); the handler itself is defined below.

token="${REIMS_BRIDGE_TOKEN:?REIMS_BRIDGE_TOKEN is required}"
port="${REIMS_BRIDGE_PORT:-8080}"
# A clipboard entry larger than this is skipped instead of blocking the relay
# or exhausting the guest bridge (SH-15).
max_bytes="${REIMS_CLIPBOARD_MAX_BYTES:-1048576}"
host="${REIMS_BRIDGE_HOST:-REPLACE_WITH_SLIRP_GATEWAY}"
url="http://${host}:${port}"
# Agent identity stamped into every /network report (see report_network):
# the bridge stores the report verbatim and the launcher only displays it,
# so these keys ride along for observability across the planned sh -> Rust
# migration (the Rust agent will send agent_impl=rust with the same keys).
# Bump agent_version (YYYY.MM.DD) whenever this script changes.
agent_impl="sh"
agent_version="2026.12.12"
# Shared folders live behind canonical symlinks: ~/ReimsShare (and
# ~/ReimsShare-<id>) point either at a kernel WebDAV mount node (live) or
# at a plain HTTP-sync directory (fallback). The mount presents the bridge
# token through a credential descriptor on fd 3 — webdavfs on current
# macOS rejects credential-bearing URLs, and -i needs a tty launchd lacks.
state_dir="$HOME/.local/share/reims"
host_last_id_file="${state_dir}/clipboard-host-last-id"
guest_counter_file="${state_dir}/clipboard-guest-counter"
guest_files_hash_file="${state_dir}/clipboard-guest-files.hash"
guest_image_hash_file="${state_dir}/clipboard-guest-image.hash"
meta_tmp_file="${state_dir}/clipboard-meta.txt"
lp_headers_file="${state_dir}/clipboard-longpoll.headers"
file_names_tmp_file="${state_dir}/clipboard-file-names.txt"
file_sizes_tmp_file="${state_dir}/clipboard-file-sizes.txt"
guest_files_list_file="${state_dir}/clipboard-guest-files.list"
guest_files_reject_file="${state_dir}/clipboard-guest-files.reject"
host_cancelled_file="${state_dir}/clipboard-host-cancelled"
host_png_tmp_file="${state_dir}/clipboard-host.png"
guest_png_tmp_file="${state_dir}/clipboard-guest.png"
input_drain_tmp_file="${state_dir}/input-drain.txt"
input_type_tmp_file="${state_dir}/input-type.txt"
paste_seq_file="${state_dir}/paste-seq.count"
paste_snap_dir="${state_dir}/paste-snap"
input_last_error_file="${state_dir}/input-last-error"
paste_signal_status_file="${state_dir}/paste-signal.status"
frontmost_tmp_file="${state_dir}/frontmost.txt"
wingeom_bin="${state_dir}/wingeom"
clip_detect_tmp_file="${state_dir}/clip-types.txt"
pasteboard_probe_tmp_file="${state_dir}/pasteboard-probe.bin"
osa_out_file="${state_dir}/osascript.out"
osa_err_file="${state_dir}/osascript.err"
agent_err_log_file="/tmp/reims-clip-agent.err.log"
folders_fetched_file="${state_dir}/.reims-folders.fetched"
host_retry_file="${state_dir}/clipboard-host-retry"
guest_files_retry_file="${state_dir}/clipboard-guest-files.retry"
guest_image_retry_file="${state_dir}/clipboard-guest-image.retry"
wingeom_pid_file="${state_dir}/wingeom.pid"
wingeom_fifo="${state_dir}/wingeom.fifo"
wingeom_reader_pid_file="${state_dir}/wingeom-reader.pid"
overlay_bin="${state_dir}/overlayd"
overlay_pid_file="${state_dir}/overlayd.pid"
overlay_state_file="${state_dir}/overlay-state.json"
overlay_action_file="${state_dir}/overlay-action.txt"
overlay_events_file="${state_dir}/overlay-events.jsonl"
overlay_conf_file="${state_dir}/overlay.conf"

# Documented globals shared across functions (initialized here so every
# reader sees a defined value under `set -u`):
#   sync_newstate     caller's newstate path variable in sync_one_root;
#                     sync_append_state itself takes the path as $1
#   sync_lock_token   token of the sync lock held by THIS process, if any
#   last              legacy text marker: last text known synced/applied
#   seen_text         last legacy text observed but NOT synced (ineligible)
#   clip_has_files    1 when the latest detection saw file URLs
#   wingeom_pid       recorded pid of the wingeom helper, when known
#   wingeom_reader_pid recorded pid of the wingeom reader subshell
#   overlay_pid       recorded pid of the overlayd helper, when known
#   overlay_last_error last guest-file upload failure tag ("" until the
#                     first failed guest-to-host file upload)
#   counter_src       outcome-counter source ("main" in this shell,
#                     "mount" in the mount-tick subshell, "sync" in the
#                     background sync worker: see bump_counter)
#   input_last_error  last queued-typing outcome tag (see
#                     set_input_last_error); "" until the first inject
#   self_pid_value    result of the last self_pid call (call it bare,
#                     never in a command substitution: see self_pid)
sync_newstate=""
sync_lock_token=""
lock_token_counter=0
lock_token_value=""
lock_mutex_held_pid=""
lock_mutex_held_for=""
self_pid_value=""
folders_tmp_counter=0
wingeom_gen_counter=0
counter_src="main"
input_last_error=""
last=""
seen_text=""
clip_has_files=0
# Clipboard policy cached from the bridge's X-Clip-Policy header (see
# bridge_longpoll_meta). Until the first answer the defaults allow
# everything — exactly the pre-policy behaviour:
#   clip_enabled     1 while clipboard sync is enabled at all
#   clip_direction   bidirectional | host_to_guest | guest_to_host
#   clip_sync_*      1 while that payload kind may travel (either way,
#                    direction aside; see guest_upload_allowed /
#                    host_apply_allowed for the combined checks)
clip_enabled=1
clip_direction="bidirectional"
clip_sync_text=1
clip_sync_files=1
clip_sync_images=1
# Longpoll state (see bridge_longpoll_meta): lp_since is the last meta
# id the bridge answered 200 with (0 at start; the bridge answers a
# set slot's current payload at once, but waits/304s on its never-set
# id-0 slot — S8c), lp_meta_* is that answer's snapshot, retained
# across 304 ticks so a failed apply retries from the same snapshot.
lp_since=0
lp_status=""
lp_meta_kind=""
lp_meta_id=""
lp_meta_size=0
wingeom_pid=""
wingeom_reader_pid=""
overlay_pid=""
overlay_last_error=""
# In-flight transfer published in the overlay state snapshot (see
# overlay_write_state): set while a host-to-guest download or a
# guest-to-host upload polls its background curl, cleared when the
# transfer ends. All zero/empty when idle.
overlay_transfer_active=0
overlay_transfer_dir=""
overlay_transfer_kind=""
overlay_transfer_name=""
overlay_transfer_index=0
overlay_transfer_count=0
overlay_transfer_bytes=0
overlay_transfer_total=0
# Pid of the background curl spawned by bridge_download_bg /
# bridge_post_file_bg, waited on by transfer_wait_bg.
bridge_bg_pid=""

mkdir -p "$state_dir" || true

# Reload the last typing-outcome tag across agent restarts (written by
# set_input_last_error on every inject outcome), sanitized the same way;
# empty ("none" in the report) until the first inject ever runs.
input_last_error="$(cat "$input_last_error_file" 2>/dev/null | tr -dc 'a-z0-9-' || true)"

# --- Signal cleanup and small validators -------------------------------------

cleanup_on_signal() {
  # Stop tracked background jobs FIRST (kill, then wait/reap each one),
  # close the credential fd, then exit. A retained paste snapshot is
  # deliberately left intact: its PRE-CLEAR markers (the AS-written
  # manifest.txt, written before the pasteboard clears, or the AS
  # staged-cc written right after staging) mean the pasteboard may
  # already have been cleared, so the next inject must restore from
  # this dir (see inject_text_paste) instead of deleting the only copy
  # of the user's previous clipboard. Snapshot bins alone (no
  # manifest.txt, no staged-cc) mean a stage that failed before the
  # clear: the pasteboard was never touched and the dir is removed.
  # The shell cc file ("manifest") is written only after a successful
  # stage, by which time both pre-clear markers exist, so it never
  # decides retention on its own.
  for job_pid in $(jobs -p 2>/dev/null); do
    kill "$job_pid" 2>/dev/null || true
  done
  for job_pid in $(jobs -p 2>/dev/null); do
    wait "$job_pid" 2>/dev/null || true
  done
  exec 3>&- 2>/dev/null || true
  if [ -f "${paste_snap_dir}/manifest.txt" ] \
      || [ -f "${paste_snap_dir}/staged-cc" ]; then
    : # Retained snapshot: leave the directory intact for next inject.
  elif [ -n "${paste_snap_dir:-}" ] && [ -d "$paste_snap_dir" ]; then
    rm -rf "$paste_snap_dir" 2>/dev/null || true
  fi
  exit 0
}

# True when $1 is a usable named-root id: non-empty, not "." or "..", and
# only [A-Za-z0-9._-]. The id "share" is handled by callers (it is the
# default root, managed separately from named roots).
valid_root_id() {
  case "$1" in
    ''|'.'|'..'|*[!A-Za-z0-9._-]*) return 1 ;;
  esac
  return 0
}

# True when the `mount` listing shows a filesystem mounted on $1. Every
# mount-listing site goes through here so the match shape stays identical.
is_mounted() {
  mount | grep -qF "on $1 ("
}

# launchd appends this shell's stderr to StandardErrorPath (see the
# plist) with no rotation of its own, so a stderr-spamming failure mode
# would grow that file for the whole session. Bound it in place: past
# 1 MiB the file is truncated (launchd writes append-mode, so the next
# write lands at the new end). Best effort; a missing or unreadable log
# (manual runs outside launchd) is a no-op.
prune_err_log() {
  err_log_size="$(stat -f %z "$agent_err_log_file" 2>/dev/null || true)"
  case "$err_log_size" in
    ''|*[!0-9]*) return 0 ;;
  esac
  if [ "$err_log_size" -gt 1048576 ]; then
    : > "$agent_err_log_file" 2>/dev/null || true
  fi
  return 0
}

# Prints $1 escaped for embedding in a JSON string: backslash, quote, tab
# and CR are escaped, other control characters are stripped.
json_escape() {
  je_out="$(printf '%s' "$1" | perl -pe 's/\\/\\\\/g; s/"/\\"/g; s/\t/\\t/g; s/\r/\\r/g; s/\n/\\n/g; s/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]//g' 2>/dev/null)"
  if [ "$?" -ne 0 ]; then
    je_out="$1"
  fi
  printf '%s' "$je_out"
}

# --- Pid/token identity, retry-after records and bounded runners -------------

# Sets self_pid_value to this shell's own pid. Callers must invoke it WITHOUT
# a command substitution (bare `self_pid; pid="$self_pid_value"`): the
# substitution subshell is a transient process whose pid would die as soon
# as it returns, and $$ inside a worker subshell still names the parent
# shell. The inner sh is forked (and exec'd) by the calling shell/worker,
# so its PPID is that caller — but only while the substitution stays a
# bare simple command: a redirection or `|| true` inside it inhibits the
# $() exec optimisation in Bash and the PPID becomes the dead substitution
# subshell instead (verified under Git Bash). Keep it exactly as written.
# Fallback chain when PPID reads empty/non-numeric: $BASHPID, then empty.
# An empty result is a hard signal, not a license to guess: try_lock with
# an empty owner pid fails safe instead of defaulting to the parent pid.
self_pid() {
  self_pid_value="$(sh -c 'printf %s "$PPID"')"
  case "$self_pid_value" in
    ''|*[!0-9]*)
      self_pid_value="${BASHPID:-}"
      case "$self_pid_value" in
        ''|*[!0-9]*) self_pid_value="" ;;
      esac
      ;;
  esac
}

# Sets lock_token_value to a lock-ownership token: normally a mktemp
# basename. Callers must invoke it bare (never in a command substitution,
# whose subshell would discard the fallback counter increment); the
# pid + epoch + counter form is used only when mktemp is unavailable, and
# the counter then increments in the calling shell. The mktemp form is
# unique; the fallback is best-effort only (same-pid/same-second
# separation rests on that shell's counter, forked workers on their
# distinct pids).
new_lock_token() {
  lock_token_tmp="$(mktemp "${state_dir}/lock-token.XXXXXX" 2>/dev/null || true)"
  if [ -n "$lock_token_tmp" ]; then
    lock_token_value="$(basename "$lock_token_tmp")"
    rm -f "$lock_token_tmp" 2>/dev/null || true
  else
    self_pid
    lock_token_counter=$((lock_token_counter + 1))
    lock_token_value="${self_pid_value:-$$}-$(date +%s)-${lock_token_counter}"
  fi
}

# Retry-after records ("<sig> <retry_after_epoch>") shared by the host-apply
# backoff and the guest-upload backoffs. The sig may itself contain spaces,
# so the deadline is parsed as the LAST field and the sig as everything
# before it.
record_retry_after() {
  # $1 = retry file, $2 = sig. Records a 60s deadline from now.
  printf '%s %s\n' "$2" $(( $(date +%s) + 60 )) > "$1" 2>/dev/null || true
}

retry_backed_off() {
  # $1 = retry file, $2 = sig. Returns 0 while the deadline is in the future.
  retry_contents="$(cat "$1" 2>/dev/null || true)"
  [ -n "$retry_contents" ] || return 1
  retry_until="${retry_contents##* }"
  retry_sig="${retry_contents% *}"
  case "$retry_until" in
    ''|*[!0-9]*) return 1 ;;
  esac
  [ "$retry_sig" = "$2" ] || return 1
  [ "$(date +%s)" -lt "$retry_until" ]
}

clear_retry_record() {
  # $1 = retry file, $2 = sig. Removes the record only when it names $2.
  retry_contents="$(cat "$1" 2>/dev/null || true)"
  retry_sig="${retry_contents% *}"
  if [ "$retry_sig" = "$2" ]; then
    rm -f "$1" 2>/dev/null || true
  fi
  return 0
}

# retry_gate: $1 = retry file, $2 = sig. Returns 0 when an attempt may
# proceed (recording the attempt deadline first); 1 while backed off.
# Asymmetry: the host apply sites (files/image in apply_typed_from_host)
# pre-record through this gate because an apply clobbers the pasteboard
# and must not re-run every tick after a crash/timeout for 60s. The
# guest upload sites instead record only on failure: uploads are
# idempotent and signature-gated, so a process that dies mid-upload may
# safely retry next tick, and a recorded attempt would only hide that.
retry_gate() {
  if retry_backed_off "$1" "$2"; then
    return 1
  fi
  record_retry_after "$1" "$2"
  return 0
}

# Runs one osascript invocation bounded in time. $1 = seconds, $2 = stdout
# file, $3 = stderr file, remaining args are argv for `on run`. The script
# arrives on stdin (a heredoc at the call site) and is staged to a file
# first, then the bounded wait is delegated to run_bounded below (whose
# timeouts overshoot the nominal bound by ~1s grace, then KILL/wait);
# 124 is returned on timeout, otherwise the invocation's own exit code.
stage_stdin_to_file() {
  # $1 = file to stage stdin into. Shared by run_osascript_bounded and
  # pbcopy_safe: an asynchronous command's stdin is /dev/null under
  # /bin/sh, so a caller's pipe/heredoc must reach the bounded command
  # through an explicit file redirect rather than inheritance.
  cat > "$1" 2>/dev/null || true
}

run_osascript_bounded() {
  boa_secs="$1"
  boa_out="$2"
  boa_err="$3"
  shift 3
  # Stage stdin synchronously first (see stage_stdin_to_file).
  boa_stdin_file="${boa_out}.stdin"
  stage_stdin_to_file "$boa_stdin_file"
  # The remaining "$@" MUST follow the stdin-script "-": osascript
  # passes everything after "-" as argv to `on run`. Dropping it made
  # every argv-using script die with "Can't get item 1 of {}" (-1728).
  run_bounded "$boa_secs" "$boa_out" "$boa_err" "$boa_stdin_file" osascript - "$@"
  boa_rc=$?
  rm -f "$boa_stdin_file" 2>/dev/null || true
  return "$boa_rc"
}

# Runs one plain command bounded in time, probe_mount_live style: spawn
# in the background, poll once per second, TERM then KILL after the
# grace second (re-checked with kill -0), always wait/reap, 124 on
# timeout, otherwise the command's own exit code. $1 = seconds, $2 =
# stdout file, $3 = stderr file, $4 = stdin file ("" for none), rest is
# argv. Stdin arrives via a file because an asynchronous command's
# stdin is /dev/null under /bin/sh (see run_osascript_bounded).
# Note: timeouts overshoot the nominal bound by ~1s grace (TERM at
# secs, +1s grace sleep, then KILL/wait), plus poll granularity.
run_bounded() {
  rb_secs="$1"
  rb_out="$2"
  rb_err="$3"
  rb_in="$4"
  shift 4
  if [ -n "$rb_in" ]; then
    "$@" < "$rb_in" > "$rb_out" 2> "$rb_err" &
  else
    "$@" > "$rb_out" 2> "$rb_err" &
  fi
  rb_pid=$!
  rb_waited=0
  while kill -0 "$rb_pid" 2>/dev/null; do
    if [ "$rb_waited" -ge "$rb_secs" ]; then
      kill "$rb_pid" 2>/dev/null || true
      sleep 1
      if kill -0 "$rb_pid" 2>/dev/null; then
        kill -9 "$rb_pid" 2>/dev/null || true
      fi
      wait "$rb_pid" 2>/dev/null || true
      return 124
    fi
    sleep 1
    rb_waited=$((rb_waited + 1))
  done
  wait "$rb_pid" 2>/dev/null
  rb_rc=$?
  return "$rb_rc"
}

# --- Wingeom liveness and bounded pasteboard text ----------------------------

# True when the recorded wingeom helper pid is alive AND is really the
# helper binary (a recycled pid running something else does not count)
# AND the recorded reader-subshell pid is alive: a helper without its
# reader would block or die on its next FIFO write, and a reader without
# its helper sees EOF, so either death means the pair must be restarted.
# The reader check is kill -0 only (no ps command match, unlike the
# helper): a dead reader may briefly read alive here until the main
# shell reaps it, and a just-recycled reader pid would too. That
# false-alive window is short and self-limiting: the helper's next
# FIFO write (every 250ms) gets SIGPIPE/EPIPE once the reader endpoint
# is closed, the helper dies, and the exact helper check above then
# fails, so the pair restarts on the next probe.
wingeom_alive() {
  wingeom_pid="$(cat "$wingeom_pid_file" 2>/dev/null || true)"
  case "$wingeom_pid" in
    ''|*[!0-9]*) return 1 ;;
  esac
  kill -0 "$wingeom_pid" 2>/dev/null || return 1
  wingeom_cmd="$(ps -ww -p "$wingeom_pid" -o command= 2>/dev/null || true)"
  [ "$wingeom_cmd" = "$wingeom_bin" ] || return 1
  wingeom_reader_pid="$(cat "$wingeom_reader_pid_file" 2>/dev/null || true)"
  case "$wingeom_reader_pid" in
    ''|*[!0-9]*) return 1 ;;
  esac
  kill -0 "$wingeom_reader_pid" 2>/dev/null
}


# Bounded pasteboard reads/writes: a hung pasteboard owner must not
# stall the relay loop. Timeout reads as the old failure path (empty
# output for pbpaste_safe, nonzero for pbcopy_safe).
pbpaste_safe() {
  pbpaste_out_file="${state_dir}/pbpaste.out"
  if run_bounded 5 "$pbpaste_out_file" /dev/null "" pbpaste; then
    cat "$pbpaste_out_file" 2>/dev/null || true
  fi
  return 0
}

pbcopy_safe() {
  # Stdin is staged synchronously first (see stage_stdin_to_file; the
  # same stdin-stage pattern run_osascript_bounded uses): the caller's
  # pipe lands in a temp file, then the bounded run consumes it.
  pbcopy_in_file="${state_dir}/pbcopy.in"
  stage_stdin_to_file "$pbcopy_in_file"
  run_bounded 5 /dev/null /dev/null "$pbcopy_in_file" pbcopy
}

# --- Bridge HTTP helpers (only curl sites) and network report ----------------

# curl helpers shared by every bridge call: same Authorization header as
# the original inline invocations. Call-site inventory (use exactly one
# of these classifications per call):
# - bridge_download (retry 2): ONLY the .reims-folders fetch and the
#   dav-manifest fetch — bulk/background work whose callers already run
#   off the 1s loop, so an in-curl retry stalls nothing interactive.
# - bridge_download_fast (no retry): only the /input/drain fetch now.
#   The typed downloads in apply_typed_from_host (clipboard/bytes/*,
#   clipboard/image) moved to bridge_download_bg so the panel can show
#   byte progress and cancel mid-download; their retry/backoff markers
#   still gate re-attempts. The meta read itself moved to
#   bridge_longpoll_meta below.
# - bridge_download_bg / bridge_post_file_bg (background, pid in
#   $bridge_bg_pid): typed downloads and guest file/image uploads,
#   waited on by transfer_wait_bg in ~250ms polls. Uploads scale the
#   max-time from the file size (10s up to 2 MiB, else 120s); downloads
#   always allow 120s. A foreground 3s cap made every large transfer
#   fail into its 60s retry instead of completing.
# - bridge_longpoll_meta (no -f, status in $lp_status): the foreground
#   meta longpoll at the head of every loop iteration; a 200 refreshes
#   the lp_meta_* snapshot, a 304 keeps it, anything else (incl. the
#   policy-disabled 503) skips this tick's host-to-guest apply blocks
#   (the guest-to-host detection/upload at the loop head runs on
#   every tick regardless — see the main loop).
# - bridge_download_long (no retry, 120s): sync file bodies in the
#   background sync pass only.
bridge_download() {
  curl -fsS --connect-timeout 3 --max-time 10 --retry 2 --retry-delay 1 \
    -H "Authorization: Bearer ${token}" -o "$2" "$1" >/dev/null 2>&1
}

bridge_post_stdin() {
  curl -fsS --connect-timeout 3 --max-time 10 --retry 2 --retry-delay 1 \
    -X POST -H "Authorization: Bearer ${token}" \
    --data-binary @- "$1" >/dev/null 2>&1
}

# bridge_post_stdin twin for the /input/paste signal in inject_text_paste:
# same retrying flags, plus the HTTP status captured via -w into
# $paste_signal_status_file so the caller can tell a bridge 504 (paste
# never confirmed) / curl timeout (rc 28) from any other signal failure
# for input_last_error. The status goes to a FILE, not a global: the
# caller pipes the seq through stdin, and a pipeline component's globals
# die with its subshell. With --retry, -w prints one code per attempt;
# only the last three digits (the final attempt's code) are kept.
bridge_post_paste_signal() {
  paste_signal_status="$(curl -fsS --connect-timeout 3 --max-time 10 \
    --retry 2 --retry-delay 1 -X POST \
    -H "Authorization: Bearer ${token}" --data-binary @- -o /dev/null \
    -w '%{http_code}' "$1" 2>/dev/null)"
  paste_signal_rc=$?
  paste_signal_status="$(printf '%s' "$paste_signal_status" | tail -c 3)"
  printf '%s' "$paste_signal_status" > "$paste_signal_status_file" 2>/dev/null || true
  return "$paste_signal_rc"
}

# Fast variants for per-tick work (no retries, short deadline). The
# remaining retrying posters are used only by: bridge_post_stdin for
# the detached network report, bridge_post_stdin_body for the
# clipboard/from-files registration in sync_guest_files (it also
# captures the response body: the bridge-assigned payload id), and
# bridge_post_paste_signal for the /input/paste signal in
# inject_text_paste (losing a registration or the paste signal loses
# the payload itself, unlike the calls below). Everything else is
# fast: bridge_post_stdin_fast for acks (the applied-id marker is
# recorded before the ack, so a lost ack is safe), frontmost reports,
# the wingeom reader, and the legacy text POST. Guest file/image
# uploads run through bridge_post_file_bg (background, size-scaled
# deadline) so they can publish progress and be cancelled.
bridge_curl_get_fast() {
  curl -fsS --connect-timeout 2 --max-time 3 \
    -H "Authorization: Bearer ${token}" "$1" 2>/dev/null
}

bridge_download_fast() {
  curl -fsS --connect-timeout 2 --max-time 3 \
    -H "Authorization: Bearer ${token}" -o "$2" "$1" >/dev/null 2>&1
}

bridge_post_stdin_fast() {
  curl -fsS --connect-timeout 2 --max-time 3 \
    -X POST -H "Authorization: Bearer ${token}" \
    --data-binary @- "$1" >/dev/null 2>&1
}

# Retrying poster twin that captures the response body into $2 (the
# clipboard/from-files registration response carries the
# bridge-assigned payload id; an older bridge answers 204 with an
# empty body and the caller falls back to its own counter).
bridge_post_stdin_body() {
  curl -fsS --connect-timeout 3 --max-time 10 --retry 2 --retry-delay 1 \
    -X POST -H "Authorization: Bearer ${token}" \
    --data-binary @- -o "$2" "$1" >/dev/null 2>&1
}

# Background download: spawns curl writing $2 and records its pid in
# $bridge_bg_pid for transfer_wait_bg to poll (byte progress via stat
# of the .part file, cancel via the overlay action file). Callers must
# invoke bare in the main shell so $! is the curl pid.
bridge_download_bg() {
  curl -fsS --connect-timeout 3 --max-time 120 \
    -H "Authorization: Bearer ${token}" -o "$2" "$1" </dev/null >/dev/null 2>&1 &
  bridge_bg_pid=$!
}

# Background file upload: $1 = URL, $2 = local file, $3 = curl
# --max-time seconds (callers scale it from the file size). Same
# polling contract as bridge_download_bg.
bridge_post_file_bg() {
  curl -fsS --connect-timeout 3 --max-time "$3" \
    -X POST -H "Authorization: Bearer ${token}" \
    --data-binary "@$2" "$1" </dev/null >/dev/null 2>&1 &
  bridge_bg_pid=$!
}

# Long-transfer DAV variants for the background sync passes (not the 1s
# loop): PUT/GET bodies keep the original 120s bound, DELETE/PROPFIND
# the original 10s bound, none of them retry inside curl.
bridge_upload_file() {
  curl -fsS --connect-timeout 3 --max-time 120 \
    -H "Authorization: Bearer ${token}" -T "$2" "$1" >/dev/null 2>&1
}

bridge_download_long() {
  curl -fsS --connect-timeout 3 --max-time 120 \
    -H "Authorization: Bearer ${token}" -o "$2" "$1" >/dev/null 2>&1
}

bridge_delete() {
  curl -fsS --connect-timeout 3 --max-time 10 -X DELETE \
    -H "Authorization: Bearer ${token}" "$1" >/dev/null 2>&1
}

bridge_propfind() {
  curl -fsS --connect-timeout 3 --max-time 10 -X PROPFIND \
    -H "Depth: 0" -H "Authorization: Bearer ${token}" "$1" 2>/dev/null
}

# Combined policy checks over the cached clip_* globals (see their
# declaration): guest_upload_allowed $1 (text|files|image) is true when
# a guest-originated payload of that kind may be uploaded; the mirror
# host_apply_allowed gates applying host-originated payloads. Both
# require the master switch and the matching direction half.
guest_upload_allowed() {
  [ "$clip_enabled" = "1" ] || return 1
  case "$clip_direction" in
    bidirectional|guest_to_host) ;;
    *) return 1 ;;
  esac
  case "$1" in
    text) [ "$clip_sync_text" = "1" ] ;;
    files) [ "$clip_sync_files" = "1" ] ;;
    image) [ "$clip_sync_images" = "1" ] ;;
    *) return 1 ;;
  esac
}

host_apply_allowed() {
  [ "$clip_enabled" = "1" ] || return 1
  case "$clip_direction" in
    bidirectional|host_to_guest) ;;
    *) return 1 ;;
  esac
  case "$1" in
    text) [ "$clip_sync_text" = "1" ] ;;
    files) [ "$clip_sync_files" = "1" ] ;;
    image) [ "$clip_sync_images" = "1" ] ;;
    *) return 1 ;;
  esac
}

# Foreground meta longpoll: $1 = URL (…/clipboard/meta?since=<id>&wait=<n>),
# $2 = wait seconds. No -f: the status code is the result, captured in
# $lp_status via -w, with headers in $lp_headers_file and the body in
# $meta_tmp_file. The X-Clip-Policy header (present on 200/304, and on
# the disabled 503) refreshes the clip_* policy globals on any status.
# A 200 also refreshes the lp_meta_* snapshot and lp_since; a 304
# leaves both untouched so apply_typed_from_host can retry a failed
# apply from the same snapshot. Returns curl's own exit status.
bridge_longpoll_meta() {
  lp_max_time=$(( $2 + 5 ))
  lp_status="$(curl -sS --connect-timeout 2 --max-time "$lp_max_time" \
    -H "Authorization: Bearer ${token}" \
    -D "$lp_headers_file" -o "$meta_tmp_file" -w '%{http_code}' "$1" 2>/dev/null)"
  lp_rc=$?
  lp_policy_value="$(grep -i '^X-Clip-Policy:' "$lp_headers_file" 2>/dev/null \
    | head -n 1 | sed 's/^[^:]*: *//' | tr -d '\r' || true)"
  if [ -n "$lp_policy_value" ]; then
    lp_old_ifs="$IFS"
    IFS=';'
    set -- $lp_policy_value
    IFS="$lp_old_ifs"
    for lp_kv in "$@"; do
      case "$lp_kv" in
        enabled=*) clip_enabled="${lp_kv#enabled=}" ;;
        dir=*) clip_direction="${lp_kv#dir=}" ;;
        text=*) clip_sync_text="${lp_kv#text=}" ;;
        files=*) clip_sync_files="${lp_kv#files=}" ;;
        images=*) clip_sync_images="${lp_kv#images=}" ;;
      esac
    done
  fi
  if [ "$lp_status" = "200" ]; then
    lp_meta_kind=""
    lp_meta_id=""
    lp_meta_size=0
    lp_name_count=0
    printf '' > "$file_names_tmp_file" || true
    printf '' > "$file_sizes_tmp_file" || true
    while IFS='=' read -r lp_key lp_value || [ -n "$lp_key" ]; do
      case "$lp_key" in
        kind) lp_meta_kind="$lp_value" ;;
        id) lp_meta_id="$lp_value" ;;
        name)
          printf '%s\n' "$lp_value" >> "$file_names_tmp_file"
          # Parallel placeholder, replaced when the size= line that
          # follows each name= lands (older bridges send none: the
          # file then reads as all-zero, i.e. unknown totals).
          printf '0\n' >> "$file_sizes_tmp_file"
          lp_name_count=$((lp_name_count + 1))
          ;;
        size)
          case "$lp_value" in
            ''|*[!0-9]*) lp_value=0 ;;
          esac
          lp_meta_size="$lp_value"
          if [ "$lp_name_count" -gt 0 ]; then
            lp_sizes_tmp="${file_sizes_tmp_file}.tmp-$$"
            awk -v n="$lp_name_count" 'NR < n' "$file_sizes_tmp_file" \
              > "$lp_sizes_tmp" 2>/dev/null || true
            printf '%s\n' "$lp_value" >> "$lp_sizes_tmp"
            mv "$lp_sizes_tmp" "$file_sizes_tmp_file" 2>/dev/null || true
          fi
          ;;
      esac
    done < "$meta_tmp_file"
    # Only a real payload id advances lp_since: id 0 is the bridge's
    # never-set slot, not a version — recording it would rewind a
    # stale-but-higher since and re-arm the old instant-200 spin
    # against a bridge that still had the pre-fix behaviour (S8c).
    case "$lp_meta_id" in
      ''|*[!0-9]*) ;;
      *) if [ "$lp_meta_id" -gt 0 ]; then lp_since="$lp_meta_id"; fi ;;
    esac
  fi
  return "$lp_rc"
}

# Report this guest's addresses and default gateway, as `name=value` lines,
# so the launcher can show them (and tests can read them) without anyone
# opening a Terminal in the guest. Silent on purpose, like the mount below.
# The body runs in a subshell so its variables never leak into the loop.
report_network() (
  report=""
  iface=""
  addr=""
  gateway=""
  # Agent identity first and unconditionally (unlike the counters below,
  # which are suppressed while zero): every report names the implementation
  # and revision that produced it.
  report="${report}agent_impl=${agent_impl}
"
  report="${report}agent_version=${agent_version}
"
  for iface in en0 en1 en2; do
    addr="$(ipconfig getifaddr "$iface" 2>/dev/null || true)"
    if [ -n "$addr" ]; then
      report="${report}${iface}=${addr}
"
    fi
  done
  gateway="$(route -n get default 2>/dev/null | awk '/gateway:/ {print $2; exit}')"
  if [ -n "$gateway" ]; then
    report="${report}gateway=${gateway}
"
  fi
  for counter_name in typed_files_applied typed_files_failed typed_image_applied \
      typed_image_failed input_typed input_failed input_wedged sync_downloaded \
      sync_uploaded sync_conflicts sync_errors sync_deleted guest_files_uploaded \
      guest_files_failed; do
    # Sum the legacy numeric file plus every per-source file (see
    # bump_counter): missing or non-numeric parts count as 0.
    counter_value="$(read_number_file "${state_dir}/${counter_name}.count" 0)"
    for counter_part_file in "${state_dir}/${counter_name}.count."*; do
      [ -e "$counter_part_file" ] || continue
      [ -f "$counter_part_file" ] || continue
      counter_part="$(read_number_file "$counter_part_file" 0)"
      counter_value=$((counter_value + counter_part))
    done
    if [ "$counter_value" != "0" ]; then
      report="${report}${counter_name}=${counter_value}
"
    fi
  done
  # Last queued-typing outcome tag (see set_input_last_error): always
  # reported, sanitized to [a-z0-9-] with no spaces, "none" until the
  # first inject. The persisted file is the fallback when the global
  # is empty in this subshell (e.g. a setter that ran in a subshell).
  report_last_error="$(printf '%s' "${input_last_error:-}" | tr -dc 'a-z0-9-')"
  if [ -z "$report_last_error" ]; then
    report_last_error="$(cat "$input_last_error_file" 2>/dev/null | tr -dc 'a-z0-9-' || true)"
  fi
  [ -n "$report_last_error" ] || report_last_error="none"
  report="${report}input_last_error=${report_last_error}
"
  # No glob here: launchd runs this script under /bin/sh, so find output is
  # consumed line by line instead of relying on word splitting.
  mounted_list=""
  check_one_mount() {
    # $1 = mount node path, $2 = label to report when mounted.
    if is_mounted "$1"; then
      mounted_list="${mounted_list}$2,"
    fi
  }
  check_one_mount "${state_dir}/mount-node" "ReimsShare"
  extra_mounts_file="${state_dir}/extra-mounts.txt"
  find "$state_dir" -maxdepth 1 -type d -name 'mount-node-*' \
    > "$extra_mounts_file" 2>/dev/null || true
  mount_point=""
  while IFS= read -r mount_point || [ -n "$mount_point" ]; do
    [ -n "$mount_point" ] || continue
    check_one_mount "$mount_point" "ReimsShare-${mount_point##*/mount-node-}"
  done < "$extra_mounts_file"
  if [ -n "$mounted_list" ]; then
    report="${report}mounted=${mounted_list%,}
"
  fi
  [ -n "$report" ] || exit 0
  # Detached: a bridge outage here must not stall the relay loop.
  printf '%s' "$report" | bridge_post_stdin "${url}/network" >/dev/null 2>&1 &
)

# --- Outcome counters, percent-decoding and acks -----------------------------

# Prints the numeric contents of state file $1, or $2 when the file is
# missing or does not contain a plain non-negative integer.
read_number_file() {
  num_value="$(cat "$1" 2>/dev/null || true)"
  case "$num_value" in
    ''|*[!0-9]*) num_value="$2" ;;
  esac
  printf '%s' "$num_value"
}

# Prints "<cksum>-<byte count>" for $1, or nothing when it cannot be read.
file_checksum() {
  cksum "$1" 2>/dev/null | awk '{print $1 "-" $2}'
}

# Increments the outcome counter named $1 (literal names only, defined by
# the callers below). Counters are reported in the network report.
# Writes go to a per-source numeric file, ${name}.count.${counter_src}
# ("main" here, "mount" in the mount-tick subshell, "sync" in the sync
# worker), so concurrent processes never read-modify-write the same
# file: each source has a single sequential writer. The legacy
# ${name}.count file is never written again; report_network sums it
# with every per-source file, so pre-upgrade counts are preserved.
# The incremented value is written to a temp OUTSIDE the
# ${name}.count.* glob namespace report_network sums (a ".count-tmp-"
# name never matches ".count.*"), then renamed over the per-source
# file: a concurrent report can only read the complete old or the
# complete new value, never a torn mid-write file.
bump_counter() {
  counter_file="${state_dir}/${1}.count.${counter_src:-main}"
  counter_value="$(read_number_file "$counter_file" 0)"
  counter_tmp_file="${state_dir}/${1}.count-tmp-${counter_src:-main}-$$"
  if printf '%s' $((counter_value + 1)) > "$counter_tmp_file" 2>/dev/null; then
    if ! mv "$counter_tmp_file" "$counter_file" 2>/dev/null; then
      rm -f "$counter_tmp_file" 2>/dev/null || true
    fi
  fi
}

# Records a typed-apply failure for counter $1 and payload id $2, at most
# once per id: a bridge outage retries every second and must not inflate
# the counter into the thousands.
note_typed_failure() {
  failed_id_file="${state_dir}/${1}-failed-id"
  stored_failed_id="$(cat "$failed_id_file" 2>/dev/null || true)"
  if [ "$stored_failed_id" != "$2" ]; then
    printf '%s' "$2" > "$failed_id_file" 2>/dev/null || true
    bump_counter "$1"
  fi
}

# Percent-decodes $1 (file URL strings escape spaces and non-ASCII);
# falls back to the input unchanged when perl is unavailable.
percent_decode() {
  # Capture first: a perl failure must fall back to the input alone, never
  # concatenate partial output with the fallback.
  pd_out="$(printf '%s' "$1" | perl -pe 's/%([0-9A-Fa-f]{2})/chr hex($1)/ge' 2>/dev/null)"
  if [ "$?" -ne 0 ]; then
    printf '%s' "$1"
  else
    printf '%s' "$pd_out"
  fi
}

# POSTs a typed-payload id to /clipboard/ack; status is curl's, so callers
# only record the id as applied when the bridge confirmed receipt.
# The id>0 guard is the ack choke point (S8c): id 0 is the bridge's
# never-set slot and must never be acked — acking it only inflated
# the bridge acks counter during the empty-slot spin. The other half
# of "ack only fresh ids" already holds at every call site: the
# files/image branches return early when meta_id equals the recorded
# host_last_id, and record meta_id into host_last_id just BEFORE
# calling here, so a lost ack can never re-apply the payload.
post_ack() {
  case "$1" in
    ''|*[!0-9]*) return 1 ;;
  esac
  [ "$1" -gt 0 ] || return 1
  printf '%s' "$1" | bridge_post_stdin_fast "${url}/clipboard/ack"
}

# --- Typed clipboard: probe, host apply and guest files/image/text sync ------

# pasteboard_change_probe: $1 = expected content class ("files" or
# "image"); $2.. = expected file paths (files), or $2 = a temp file the
# probe writes the pasteboard PNG/TIFF bytes to (image). Prints line 1
# = pasteboard changeCount. For files, lines 2.. are the pasteboard's
# current file-URL paths, one per line (the caller compares SETS, so
# order and any extra/missing path matter). For image, line 2 is the
# byte length of the PNG/TIFF data found (0 when none) and the bytes
# themselves land in the $2 temp file for a file_checksum comparison.
# Prints nothing and returns nonzero on probe failure. Bounded at 5s.
# The pre-apply captures call this with no expectations and read only
# line 1; timeout_write_landed below owns the exact comparisons.
pasteboard_change_probe() {
  run_osascript_bounded 5 "$osa_out_file" "$osa_err_file" "$@" <<'APPLESCRIPT'
use framework "AppKit"
on run argv
    set pb to current application's NSPasteboard's generalPasteboard()
    set probeOut to pb's changeCount() as text
    if (item 1 of argv) is "files" then
        -- Finder copies advertise NSFilenamesPboardType (plain path
        -- strings). The FileURL property list is bookmark data on
        -- current macOS: iterating it dies with a count-message
        -- error, so readObjectsForClasses is the
        -- fallback for sources that only publish NSURL objects.
        set names to pb's propertyListForType:(current application's NSFilenamesPboardType)
        if names is not missing value then
            repeat with aName in names
                set probeOut to probeOut & linefeed & (aName as text)
            end repeat
        else
            set objs to pb's readObjectsForClasses:({current application's NSURL}) options:(missing value)
            if objs is not missing value then
                repeat with anObj in objs
                    set probeOut to probeOut & linefeed & (anObj's path() as text)
                end repeat
            end if
        end if
    else if (item 1 of argv) is "image" then
        set probeData to pb's dataForType:(current application's NSPasteboardTypePNG)
        if probeData is missing value then
            set probeData to pb's dataForType:(current application's NSPasteboardTypeTIFF)
        end if
        set probeLen to 0
        if probeData is not missing value then
            set probeLen to length of probeData
            if (count of argv) > 1 then
                probeData's writeToFile:(item 2 of argv) atomically:(true)
            end if
        end if
        set probeOut to probeOut & linefeed & (probeLen as text)
    end if
    return probeOut
end run
APPLESCRIPT
  probe_cc_rc=$?
  [ "$probe_cc_rc" -eq 0 ] || return 1
  cat "$osa_out_file" 2>/dev/null || true
  return 0
}

# timeout_write_landed: decides whether a timed-out (rc 124) typed apply
# actually landed. $1 = class ("files"/"image"), $2 = changeCount
# captured before the apply, $3 = expected file_checksum for image
# ("" for files), remaining args = expected downloaded paths (files).
# Exact comparison, not mere class presence: for files the pasteboard
# path SET must equal the expected downloaded set (a different file
# copy made during the timeout must not read as landed); for image
# the probe-written temp's file_checksum (cksum + byte length) must
# equal the host PNG checksum computed at download time. Same-class
# limitation, stated plainly: an image the pasteboard serves only as
# re-encoded TIFF, or a PNG re-encode whose bytes differ from the host
# file, checksums differently and reads as NOT landed even though the
# apply landed — the conservative direction (counted failed, retried
# after the 60s backoff) rather than a false "applied".
timeout_write_landed() {
  twl_class="$1"
  twl_cc_before="$2"
  twl_expected_sum="$3"
  shift 3
  case "$twl_cc_before" in
    ''|*[!0-9]*) return 1 ;;
  esac
  if [ "$twl_class" = "files" ]; then
    twl_probe_out="$(pasteboard_change_probe files "$@")"
    [ -n "$twl_probe_out" ] || return 1
    twl_cc_after="$(printf '%s' "$twl_probe_out" | head -1)"
    case "$twl_cc_after" in
      ''|*[!0-9]*) return 1 ;;
    esac
    [ "$twl_cc_after" != "$twl_cc_before" ] || return 1
    # Set compare: sorted expected downloaded paths vs sorted paths
    # lines 2.. of the probe output.
    twl_expected_set="$(printf '%s\n' "$@" | LC_ALL=C sort)"
    twl_actual_set="$(printf '%s' "$twl_probe_out" | tail -n +2 | LC_ALL=C sort)"
    [ "$twl_expected_set" = "$twl_actual_set" ]
    return $?
  fi
  rm -f "$pasteboard_probe_tmp_file" 2>/dev/null || true
  twl_probe_out="$(pasteboard_change_probe image "$pasteboard_probe_tmp_file")"
  [ -n "$twl_probe_out" ] || return 1
  twl_cc_after="$(printf '%s' "$twl_probe_out" | head -1)"
  case "$twl_cc_after" in
    ''|*[!0-9]*) return 1 ;;
  esac
  [ "$twl_cc_after" != "$twl_cc_before" ] || return 1
  [ -f "$pasteboard_probe_tmp_file" ] || return 1
  twl_probe_sum="$(file_checksum "$pasteboard_probe_tmp_file")"
  [ -n "$twl_probe_sum" ] && [ "$twl_probe_sum" = "$twl_expected_sum" ]
}

# Prunes ~/ReimsClipboard-<id>/ staging dirs after a files payload was
# successfully applied: $1 is the just-applied payload's dir and is never
# removed. Every applied payload stages a fresh dir (up to the bridge's
# files cap each), while the pasteboard only ever points at the newest
# one, so without pruning the home folder grows by one dir per files
# clipboard forever. Keeps the current dir plus the freshest other dir
# by mtime (an app may still read the previous payload through the file
# reference it pasted), and removes every older one. Line-based
# find+stat (home paths may contain spaces), sorted ascending by mtime
# in a temp list file outside the ReimsClipboard-* namespace
# (find -type d also excludes symlinks: only real staging dirs go).
# Best effort: any listing failure leaves the dirs alone, and callers
# invoke this only after a successful apply, never after a failed one.
prune_old_clipboard_dirs() {
  prune_list_file="${state_dir}/clipboard-dirs-prune.txt"
  prune_freshest_other=""
  find "$HOME" -maxdepth 1 -type d -name 'ReimsClipboard-*' \
    -exec stat -f '%m %N' {} + 2>/dev/null | LC_ALL=C sort -n \
    > "$prune_list_file" 2>/dev/null || true
  while IFS= read -r prune_line || [ -n "$prune_line" ]; do
    [ -n "$prune_line" ] || continue
    prune_path="${prune_line#* }"
    if [ "$prune_path" != "$1" ]; then
      prune_freshest_other="$prune_path"
    fi
  done < "$prune_list_file"
  while IFS= read -r prune_line || [ -n "$prune_line" ]; do
    [ -n "$prune_line" ] || continue
    prune_path="${prune_line#* }"
    if [ "$prune_path" != "$1" ] && [ "$prune_path" != "$prune_freshest_other" ]; then
      rm -rf "$prune_path" 2>/dev/null || true
    fi
  done < "$prune_list_file"
  rm -f "$prune_list_file" 2>/dev/null || true
  return 0
}

# Host-to-guest typed sync. Consumes the meta snapshot the loop's
# bridge_longpoll_meta refreshed (or retained across a 304); never
# fetches meta itself. Text payloads are applied by the legacy loop
# above this call in the same tick, with a lazy /clipboard fetch here
# only for a new text id the legacy block somehow missed; files and
# image payloads are applied once per id (tracked in
# $host_last_id_file) and then acked. Each kind is gated by
# host_apply_allowed before any download or pasteboard write.
apply_typed_from_host() {
  meta_kind="$lp_meta_kind"
  meta_id="$lp_meta_id"
  case "$meta_id" in
    ''|*[!0-9]*) return 0 ;;
  esac
  # id 0 is the bridge's never-set slot, not a payload (S8c): applying
  # it would clear the pasteboard to empty text and, in the text
  # branch below, overwrite host_last_id with 0 — destroying the
  # dedup marker every later fresh id is compared against. The
  # bridge longpoll no longer answers 200 for it; this guard keeps a
  # stray or retained snapshot harmless if one ever arrives.
  if [ "$meta_id" -eq 0 ]; then
    return 0
  fi
  typed_last_id="$(read_number_file "$host_last_id_file" 0)"
  case "$meta_kind" in
    text)
      host_apply_allowed text || return 0
      if [ "$meta_id" != "$typed_last_id" ]; then
        lazy_remote="$(bridge_curl_get_fast "${url}/clipboard" || true)"
        if [ -n "$lazy_remote" ] && [ "$lazy_remote" != "$last" ]; then
          lazy_local="$(pbpaste_safe)"
          if [ "$lazy_remote" != "$lazy_local" ] \
              && printf '%s' "$lazy_remote" | pbcopy_safe; then
            last="$lazy_remote"
            seen_text="$lazy_remote"
            overlay_note_event h2g text "" "${#lazy_remote}" ok "" done
          fi
        fi
        printf '%s' "$meta_id" > "$host_last_id_file" || true
      fi
      return 0
      ;;
    files)
      host_apply_allowed files || return 0
      [ "$meta_id" != "$typed_last_id" ] || return 0
      # A payload the user cancelled in the overlay is not silently
      # re-downloaded on a later tick; a new host post (new id) is.
      if [ "$(cat "$host_cancelled_file" 2>/dev/null || true)" = "$meta_id" ]; then
        return 0
      fi
      # Backoff: a failed apply must not re-run every tick for 60s.
      if ! retry_gate "$host_retry_file" "$meta_id"; then
        return 0
      fi
      # Not ~/Downloads: macOS TCC gates that folder per responsible
      # process, and a launchd agent cannot answer the prompt — writes
      # there fail silently. A plain home-level folder needs no grant.
      download_dir="$HOME/ReimsClipboard-${meta_id}"
      mkdir -p "$download_dir" || true
      download_ok=1
      file_count=0
      dl_name=""
      # Byte progress + cancel: each file downloads into <name>.part
      # via a background curl while transfer_wait_bg polls stat and
      # publishes the overlay transfer section; the .part is renamed
      # only when the byte count matches the meta size= expectation
      # (unknown/0 from an older bridge: curl success is enough).
      total_file_count="$(awk 'END {print NR+0}' "$file_names_tmp_file" 2>/dev/null || true)"
      case "$total_file_count" in
        ''|*[!0-9]*) total_file_count=0 ;;
      esac
      expected_total_bytes="$(awk '{s+=$1} END {print s+0}' "$file_sizes_tmp_file" 2>/dev/null || true)"
      case "$expected_total_bytes" in
        ''|*[!0-9]*) expected_total_bytes=0 ;;
      esac
      [ -f "$file_sizes_tmp_file" ] || printf '' > "$file_sizes_tmp_file" 2>/dev/null || true
      dl_sizes_fd=0
      if [ -f "$file_sizes_tmp_file" ]; then
        exec 3< "$file_sizes_tmp_file"
        dl_sizes_fd=1
      fi
      dl_started=0
      dl_cancelled=0
      dl_bytes_done=0
      dl_expected=0
      dl_actual=0
      dl_part_path=""
      set --
      while IFS= read -r dl_name || [ -n "$dl_name" ]; do
        dl_expected=0
        if [ "$dl_sizes_fd" -eq 1 ]; then
          IFS= read -r dl_expected <&3 || true
        fi
        case "$dl_expected" in
          ''|*[!0-9]*) dl_expected=0 ;;
        esac
        case "$dl_name" in
          ''|'.'|'..'|*/*|*\\*) download_ok=0; continue ;;
        esac
        file_count=$((file_count + 1))
        dl_path="${download_dir}/${dl_name}"
        dl_part_path="${dl_path}.part"
        rm -f "$dl_part_path" || true
        if [ "$dl_started" -eq 0 ]; then
          dl_started=1
          overlay_note_event h2g files "$dl_name" "$expected_total_bytes" ok "" started
        fi
        overlay_transfer_set h2g files "$dl_name" "$file_count" "$total_file_count" 0 "$dl_expected"
        bridge_download_bg "${url}/clipboard/bytes/${meta_id}/$(url_encode_path "$dl_name")" "$dl_part_path"
        transfer_wait_bg "$dl_part_path"
        tw_rc=$?
        if [ "$tw_rc" -eq 2 ]; then
          dl_cancelled=1
          rm -f "$dl_part_path" || true
          break
        fi
        if [ "$tw_rc" -ne 0 ]; then
          download_ok=0
          rm -f "$dl_part_path" || true
          continue
        fi
        dl_actual="$(stat -f %z "$dl_part_path" 2>/dev/null || true)"
        case "$dl_actual" in
          ''|*[!0-9]*) dl_actual=0 ;;
        esac
        if [ "$dl_expected" -gt 0 ] && [ "$dl_actual" != "$dl_expected" ]; then
          download_ok=0
          rm -f "$dl_part_path" || true
          continue
        fi
        if ! mv "$dl_part_path" "$dl_path"; then
          download_ok=0
          continue
        fi
        dl_bytes_done=$((dl_bytes_done + dl_actual))
        set -- "$@" "$dl_path"
        overlay_note_event h2g files "$dl_name" "$dl_actual" ok "" progress
      done < "$file_names_tmp_file"
      if [ "$dl_sizes_fd" -eq 1 ]; then
        exec 3<&- || true
      fi
      overlay_transfer_clear
      if [ "$dl_cancelled" -eq 1 ]; then
        # User cancelled: nothing from this payload reaches the
        # pasteboard; the cancelled-id marker keeps later ticks from
        # re-downloading it until the host posts a new id (the 60s
        # retry gate above stays intact for genuine failures).
        printf '%s' "$meta_id" > "$host_cancelled_file" || true
        note_typed_failure typed_files_failed "$meta_id"
        overlay_last_error="cancelled"
        overlay_note_event h2g files "$dl_name" "$transfer_poll_bytes" failed cancelled done
        return 0
      fi
      if [ "$download_ok" -eq 1 ] && [ "$file_count" -gt 0 ]; then
        # AppleScript's `set clipboard to POSIX file` is rejected on current
        # macOS (-10006); publishing file URLs through AppKit works. Paths
        # travel as argv (never interpolated), the heredoc stays a plain
        # command (heredoc parsing inside conditions can misfeed the
        # interpreter under /bin/sh), and the write result is checked.
        # Applying phase: keep the panel honest while the bounded
        # probe+write below run (download bytes are complete here).
        overlay_transfer_set h2g files "$(head -n 1 "$file_names_tmp_file" 2>/dev/null || true)" "$file_count" "$total_file_count" "$dl_bytes_done" "$expected_total_bytes"
        overlay_write_state || true
        # Capture the changeCount before applying so a timeout-after-write
        # (rc 124 below) can be probed instead of counted as a failure.
        pb_probe_before="$(pasteboard_change_probe files "$@")"
        pb_cc_before="$(printf '%s' "$pb_probe_before" | head -1)"
        run_osascript_bounded 10 "$osa_out_file" "$osa_err_file" "$@" <<'APPLESCRIPT'
use framework "AppKit"
on run argv
    set urls to (current application's NSMutableArray's array)
    repeat with p in argv
        urls's addObject:((current application's NSURL's fileURLWithPath:p))
    end repeat
    set pb to current application's NSPasteboard's generalPasteboard()
    pb's clearContents()
    set writeOk to pb's writeObjects:urls
    if writeOk is false then return "fail"
    return "ok"
end run
APPLESCRIPT
        osc_rc=$?
        osc_out="$(cat "$osa_out_file" 2>/dev/null || true)"
        typed_applied=0
        if [ "$osc_rc" -eq 0 ] && [ "$osc_out" = "ok" ]; then
          typed_applied=1
        elif [ "$osc_rc" -eq 124 ]; then
          # Timeout-after-write: the apply may have landed before the
          # kill. Probe once (5s) with the exact expectation (see
          # timeout_write_landed): changeCount moved AND the pasteboard
          # path set equals the downloaded paths still in "$@". A probe
          # failure falls through to the failure path.
          if timeout_write_landed files "$pb_cc_before" "" "$@"; then
            typed_applied=1
          fi
        fi
        overlay_transfer_clear
        if [ "$typed_applied" -eq 1 ]; then
          # Record before the ack: an ack failure must never re-apply this
          # payload and clobber copies the user made meanwhile.
          printf '%s' "$meta_id" > "$host_last_id_file" || true
          clear_retry_record "$host_retry_file" "$meta_id"
          # The apply landed, so this payload supersedes every older
          # staged dir: prune to this dir plus the freshest previous
          # one. (A failed apply never reaches here and prunes nothing.)
          prune_old_clipboard_dirs "$download_dir"
          if post_ack "$meta_id"; then
            bump_counter typed_files_applied
            overlay_note_event h2g files "$(head -n 1 "$file_names_tmp_file" 2>/dev/null || true)" "$dl_bytes_done" ok "" done
          fi
          last="$(pbpaste_safe)"
          seen_text="$last"
        else
          note_typed_failure typed_files_failed "$meta_id"
          overlay_note_event h2g files "$(head -n 1 "$file_names_tmp_file" 2>/dev/null || true)" "$dl_bytes_done" failed apply-failed done
        fi
      elif [ "$file_count" -gt 0 ]; then
        note_typed_failure typed_files_failed "$meta_id"
        overlay_note_event h2g files "$(head -n 1 "$file_names_tmp_file" 2>/dev/null || true)" "$dl_bytes_done" failed download-failed done
      fi
      return 0
      ;;
    image)
      host_apply_allowed image || return 0
      [ "$meta_id" != "$typed_last_id" ] || return 0
      # User-cancelled payload: skip until the host posts a new id
      # (same marker as the files branch).
      if [ "$(cat "$host_cancelled_file" 2>/dev/null || true)" = "$meta_id" ]; then
        return 0
      fi
      if ! retry_gate "$host_retry_file" "$meta_id"; then
        return 0
      fi
      # Background download into a .part with the same progress/cancel
      # polling as files; renamed only at the meta size= byte count.
      img_part_file="${host_png_tmp_file}.part"
      rm -f "$img_part_file" || true
      overlay_transfer_set h2g image image 1 1 0 "$lp_meta_size"
      overlay_note_event h2g image image "$lp_meta_size" ok "" started
      bridge_download_bg "${url}/clipboard/image" "$img_part_file"
      transfer_wait_bg "$img_part_file"
      tw_rc=$?
      overlay_transfer_clear
      if [ "$tw_rc" -eq 2 ]; then
        rm -f "$img_part_file" || true
        printf '%s' "$meta_id" > "$host_cancelled_file" || true
        note_typed_failure typed_image_failed "$meta_id"
        overlay_last_error="cancelled"
        overlay_note_event h2g image image "$transfer_poll_bytes" failed cancelled done
        return 0
      fi
      if [ "$tw_rc" -ne 0 ]; then
        rm -f "$img_part_file" || true
        note_typed_failure typed_image_failed "$meta_id"
        overlay_note_event h2g image image 0 failed download-failed done
        return 0
      fi
      img_actual_bytes="$(stat -f %z "$img_part_file" 2>/dev/null || true)"
      case "$img_actual_bytes" in
        ''|*[!0-9]*) img_actual_bytes=0 ;;
      esac
      case "$lp_meta_size" in
        ''|*[!0-9]*) lp_meta_size=0 ;;
      esac
      if [ "$lp_meta_size" -gt 0 ] && [ "$img_actual_bytes" != "$lp_meta_size" ]; then
        rm -f "$img_part_file" || true
        note_typed_failure typed_image_failed "$meta_id"
        overlay_note_event h2g image image "$img_actual_bytes" failed download-failed done
        return 0
      fi
      if ! mv "$img_part_file" "$host_png_tmp_file"; then
        note_typed_failure typed_image_failed "$meta_id"
        overlay_note_event h2g image image "$img_actual_bytes" failed download-failed done
        return 0
      fi
      overlay_note_event h2g image image "$img_actual_bytes" ok "" progress
      # Own echo: bytes identical to the last guest upload are our own
      # payload coming back — ack and record the id, never re-apply.
      host_png_sum="$(file_checksum "$host_png_tmp_file")"
      stored_image_sum="$(cat "$guest_image_hash_file" 2>/dev/null || true)"
      if [ -n "$host_png_sum" ] && [ "$host_png_sum" = "$stored_image_sum" ]; then
        printf '%s' "$meta_id" > "$host_last_id_file" || true
        clear_retry_record "$host_retry_file" "$meta_id"
        post_ack "$meta_id" || true
        return 0
      fi
      # AppKit path: the classic `read … as «class PNGf»` idiom fails to
      # compile on current macOS, and a swallowed error here would look
      # like success — no try block, the exit code is the verdict.
      # Capture the changeCount before applying (timeout-after-write
      # probe below, as in the files branch).
      pb_probe_before="$(pasteboard_change_probe image "$pasteboard_probe_tmp_file")"
      pb_cc_before="$(printf '%s' "$pb_probe_before" | head -1)"
      run_osascript_bounded 10 "$osa_out_file" "$osa_err_file" "$host_png_tmp_file" <<'APPLESCRIPT'
use framework "AppKit"
on run argv
    set imgData to (current application's NSData's dataWithContentsOfFile:(item 1 of argv))
    if imgData is missing value then return "fail"
    set img to (current application's NSImage's alloc)'s initWithData:imgData
    if img is missing value then return "fail"
    set pb to current application's NSPasteboard's generalPasteboard()
    pb's clearContents()
    set writeOk to pb's writeObjects:{img}
    if writeOk is false then return "fail"
    return "ok"
end run
APPLESCRIPT
      osc_rc=$?
      osc_out="$(cat "$osa_out_file" 2>/dev/null || true)"
      typed_applied=0
      if [ "$osc_rc" -eq 0 ] && [ "$osc_out" = "ok" ]; then
        typed_applied=1
      elif [ "$osc_rc" -eq 124 ]; then
        # Timeout-after-write probe (see the files branch and
        # timeout_write_landed): applied only when the changeCount
        # moved AND the probe-written temp checksums exactly like the
        # host PNG downloaded above ($host_png_sum, cksum + length).
        if timeout_write_landed image "$pb_cc_before" "$host_png_sum"; then
          typed_applied=1
        fi
      fi
      if [ "$typed_applied" -eq 1 ]; then
        # Record before the ack (see the files branch): an ack failure
        # must not cause a re-apply over interim user copies.
        printf '%s' "$meta_id" > "$host_last_id_file" || true
        clear_retry_record "$host_retry_file" "$meta_id"
        host_png_sum="$(file_checksum "$host_png_tmp_file")"
        if [ -n "$host_png_sum" ]; then
          # Seed the guest-to-host image hash with the bytes just applied so
          # capturing this same pasteboard image is not uploaded straight
          # back as a new payload.
          printf '%s' "$host_png_sum" > "$guest_image_hash_file" || true
        fi
        if post_ack "$meta_id"; then
          bump_counter typed_image_applied
          h2g_image_bytes="$(stat -f %z "$host_png_tmp_file" 2>/dev/null || true)"
          overlay_note_event h2g image image "$h2g_image_bytes" ok "" done
        fi
        last="$(pbpaste_safe)"
        seen_text="$last"
      else
        note_typed_failure typed_image_failed "$meta_id"
        overlay_note_event h2g image image 0 failed apply-failed done
      fi
      return 0
      ;;
    *)
      return 0
      ;;
  esac
}

# True when $1 (a file basename) may register under upload prefix $2:
# the bridge clipboard-name policy mirrored agent-side so a name that
# could never register is refused VISIBLY (bad-name event) instead of
# silently dropped like the old ASCII-charset filter did. Unicode,
# brackets and internal spaces pass (url_encode_path percent-encodes
# them byte-wise for the portal); separators, Windows-invalid
# characters, controls, edge spaces/dots and an over-long
# prefix+basename (>255 bytes, the portal segment cap) do not.
guest_clip_name_ok() {
  case "$1" in
    ''|'.'|'..'|' '*|*' ') return 1 ;;
  esac
  case "$1" in
    *'.') return 1 ;;
  esac
  gcn_len="$(printf '%s%s' "$2" "$1" | wc -c | tr -d ' ')"
  case "$gcn_len" in
    ''|*[!0-9]*) return 1 ;;
  esac
  [ "$gcn_len" -le 255 ] || return 1
  printf '%s' "$1" | perl -ne 'exit 1 if m{[/\\:*?"<>|\x00-\x1f\x7f]}' 2>/dev/null
}

# Records one failed/rejected guest-to-host file: failed counter +
# last-error tag + ring event with the short reason code.
guest_note_reject() {
  bump_counter guest_files_failed
  overlay_last_error="$3"
  overlay_note_event g2h files "$1" "$2" failed "$3" done
}

# Uploads every file on the guest pasteboard to the bridge file
# portal and registers them as ONE files payload. $1 = pasteboard
# changeCount at detection: the dedup signature covers cc + each
# path|size|mtime, so re-copying the same unchanged file (new cc)
# uploads again instead of reading as "already sent". Files already
# staged under ~/ReimsClipboard-* (our own host-applied payloads) are
# never re-uploaded.
sync_guest_files() {
  gu_cc="$1"
  case "$gu_cc" in
    ''|*[!0-9]*) gu_cc=0 ;;
  esac
  gu_work_file="${state_dir}/clipboard-guest-files.work"
  gu_work2_file="${state_dir}/clipboard-guest-files.work2"
  gu_reg_resp_file="${state_dir}/clipboard-guest-files.regresp"
  # Bridge clipboard files cap (MAX_CLIPBOARD_FILES_BYTES), mirrored so
  # an over-cap batch is refused visibly BEFORE the first upload.
  gu_max_total_bytes=134217728
  gu_count="$(awk 'END {print NR+0}' "$guest_files_list_file" 2>/dev/null || true)"
  case "$gu_count" in
    ''|*[!0-9]*) gu_count=0 ;;
  esac
  # Pass 1: signature + per-file status work file ("path|size|status",
  # parsed back from the right so paths containing '|' survive).
  gu_sig_input="cc=${gu_cc}"
  gu_total_size=0
  gu_first_name=""
  gu_all_echo=1
  printf '' > "$gu_work_file" || true
  while IFS= read -r gu_path || [ -n "$gu_path" ]; do
    [ -n "$gu_path" ] || continue
    case "$gu_path" in
      "$HOME"/ReimsClipboard-*/*) ;;
      *)
        gu_all_echo=0
        if [ -z "$gu_first_name" ]; then
          gu_first_name="${gu_path##*/}"
        fi
        ;;
    esac
    if [ -f "$gu_path" ]; then
      gu_size="$(stat -f %z "$gu_path" 2>/dev/null || true)"
      gu_mtime="$(stat -f %m "$gu_path" 2>/dev/null || true)"
      case "$gu_size" in
        ''|*[!0-9]*) gu_size=0 ;;
      esac
      gu_sig_input="${gu_sig_input}
${gu_path}|${gu_size}|${gu_mtime}"
      printf '%s|%s|ok\n' "$gu_path" "$gu_size" >> "$gu_work_file"
      gu_total_size=$((gu_total_size + gu_size))
    elif [ -d "$gu_path" ]; then
      gu_sig_input="${gu_sig_input}
${gu_path}|dir"
      printf '%s|0|dir\n' "$gu_path" >> "$gu_work_file"
    else
      gu_sig_input="${gu_sig_input}
${gu_path}|missing"
      printf '%s|0|missing\n' "$gu_path" >> "$gu_work_file"
    fi
  done < "$guest_files_list_file"
  gu_sig="$(printf '%s' "$gu_sig_input" | cksum 2>/dev/null || true)"
  [ -n "$gu_sig" ] || gu_sig="cc${gu_cc}"
  stored_file_sig="$(cat "$guest_files_hash_file" 2>/dev/null || true)"
  if [ "$gu_sig" = "$stored_file_sig" ]; then
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  if [ "$gu_all_echo" -eq 1 ]; then
    # Only our own staged payloads: handled, never uploaded.
    printf '%s' "$gu_sig" > "$guest_files_hash_file" || true
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  if [ "$gu_count" -gt 64 ]; then
    printf '%s' "$gu_sig" > "$guest_files_hash_file" || true
    guest_note_reject "$gu_first_name" "$gu_total_size" too-many-files
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  # Policy gate: refusing silently hid hypothesis "files off"; refuse
  # ONCE per pasteboard copy (reject marker), leaving the sig unstored
  # so enabling files uploads this same copy on a later tick.
  if ! guest_upload_allowed files; then
    stored_reject="$(cat "$guest_files_reject_file" 2>/dev/null || true)"
    if [ "$stored_reject" != "${gu_sig}|policy-files-off" ]; then
      printf '%s|policy-files-off' "$gu_sig" > "$guest_files_reject_file" || true
      guest_note_reject "$gu_first_name" "$gu_total_size" policy-files-off
    fi
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  if retry_backed_off "$guest_files_retry_file" "$gu_sig"; then
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  guest_counter="$(read_number_file "$guest_counter_file" 0)"
  guest_counter_next=$((guest_counter + 1))
  guest_upload_prefix="clip-${guest_counter_next}-"
  # Pass 2: classify. Permanent per-file problems (folder, missing,
  # unregistrable name) are refused visibly for just that file; the
  # rest of the batch still uploads.
  gu_upload_count=0
  gu_upload_bytes=0
  gu_first_upload_base=""
  gu_used_names=""
  printf '' > "$gu_work2_file" || true
  while IFS= read -r gu_line || [ -n "$gu_line" ]; do
    [ -n "$gu_line" ] || continue
    gu_status="${gu_line##*|}"
    gu_rest="${gu_line%|*}"
    gu_size="${gu_rest##*|}"
    gu_path="${gu_rest%|*}"
    case "$gu_path" in
      "$HOME"/ReimsClipboard-*/*) continue ;;
    esac
    gu_base="${gu_path##*/}"
    if [ "$gu_status" = "dir" ]; then
      guest_note_reject "$gu_base" 0 is-dir
      continue
    fi
    if [ "$gu_status" = "missing" ]; then
      guest_note_reject "$gu_base" 0 missing
      continue
    fi
    if ! guest_clip_name_ok "$gu_base" "$guest_upload_prefix"; then
      guest_note_reject "$gu_base" "$gu_size" bad-name
      continue
    fi
    gu_upload_name="${guest_upload_prefix}${gu_base}"
    gu_suffix=2
    while printf '%s\n' "$gu_used_names" | grep -qxF "$gu_upload_name" 2>/dev/null; do
      gu_upload_name="${guest_upload_prefix}${gu_base}-${gu_suffix}"
      gu_suffix=$((gu_suffix + 1))
    done
    gu_name_len="$(printf '%s' "$gu_upload_name" | wc -c | tr -d ' ')"
    case "$gu_name_len" in
      ''|*[!0-9]*) gu_name_len=0 ;;
    esac
    if [ "$gu_name_len" -gt 255 ]; then
      guest_note_reject "$gu_base" "$gu_size" bad-name
      continue
    fi
    gu_used_names="${gu_used_names}
${gu_upload_name}"
    printf '%s|%s|%s|%s\n' "$gu_path" "$gu_size" "$gu_base" "$gu_upload_name" >> "$gu_work2_file"
    gu_upload_count=$((gu_upload_count + 1))
    gu_upload_bytes=$((gu_upload_bytes + gu_size))
    if [ -z "$gu_first_upload_base" ]; then
      gu_first_upload_base="$gu_base"
    fi
  done < "$gu_work_file"
  if [ "$gu_upload_count" -eq 0 ]; then
    # Everything was permanently refused above (or echoed): this copy
    # is handled; a re-copy (new cc) re-evaluates.
    printf '%s' "$gu_sig" > "$guest_files_hash_file" || true
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  if [ "$gu_upload_bytes" -gt "$gu_max_total_bytes" ]; then
    guest_note_reject "$gu_first_upload_base" "$gu_upload_bytes" too-large
    printf '%s' "$gu_sig" > "$guest_files_hash_file" || true
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  overlay_note_event g2h files "$gu_first_upload_base" "$gu_upload_bytes" ok "" started
  gu_index=0
  while IFS= read -r gu_line || [ -n "$gu_line" ]; do
    [ -n "$gu_line" ] || continue
    gu_upload_name="${gu_line##*|}"
    gu_rest="${gu_line%|*}"
    gu_base="${gu_rest##*|}"
    gu_rest="${gu_rest%|*}"
    gu_size="${gu_rest##*|}"
    gu_path="${gu_rest%|*}"
    gu_index=$((gu_index + 1))
    overlay_transfer_set g2h files "$gu_base" "$gu_index" "$gu_upload_count" 0 "$gu_size"
    gu_max_time=120
    if [ "$gu_size" -le 2097152 ]; then
      gu_max_time=10
    fi
    bridge_post_file_bg "${url}/files/$(url_encode_path "$gu_upload_name")" "$gu_path" "$gu_max_time"
    transfer_wait_bg ""
    tw_rc=$?
    if [ "$tw_rc" -eq 2 ]; then
      overlay_transfer_clear
      # Cancelled copy: store its signature so the same pasteboard
      # content is not resent unprompted; a re-copy (new cc) sends.
      printf '%s' "$gu_sig" > "$guest_files_hash_file" || true
      guest_note_reject "$gu_base" "$gu_size" cancelled
      rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
      return 0
    fi
    if [ "$tw_rc" -ne 0 ]; then
      overlay_transfer_clear
      record_retry_after "$guest_files_retry_file" "$gu_sig"
      guest_note_reject "$gu_base" "$gu_size" upload-failed
      rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
      return 0
    fi
    overlay_note_event g2h files "$gu_base" "$gu_size" ok "" progress
  done < "$gu_work2_file"
  overlay_transfer_clear
  # Register once for the whole batch. The id= line keeps the request
  # shape older bridges expect; the bridge assigns the real id and
  # returns it in the body (fallback: our counter for an older bridge).
  { printf 'id=%s\n' "$guest_counter_next"
    while IFS= read -r gu_line || [ -n "$gu_line" ]; do
      printf 'name=%s\n' "${gu_line##*|}"
    done < "$gu_work2_file"
  } | bridge_post_stdin_body "${url}/clipboard/from-files" "$gu_reg_resp_file"
  gu_reg_rc=$?
  if [ "$gu_reg_rc" -ne 0 ]; then
    record_retry_after "$guest_files_retry_file" "$gu_sig"
    guest_note_reject "$gu_first_upload_base" "$gu_upload_bytes" register-failed
    rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
    return 0
  fi
  gu_server_id="$(cat "$gu_reg_resp_file" 2>/dev/null | tr -dc '0-9' || true)"
  gu_server_id="$(printf '%s' "$gu_server_id" | cut -c 1-20)"
  case "$gu_server_id" in
    ''|*[!0-9]*) gu_server_id="$guest_counter_next" ;;
  esac
  clear_retry_record "$guest_files_retry_file" "$gu_sig"
  printf '%s' "$guest_counter_next" > "$guest_counter_file" || true
  # This payload originated here; record the bridge-assigned id as
  # already applied so the host-to-guest step does not download the
  # same files back.
  printf '%s' "$gu_server_id" > "$host_last_id_file" || true
  printf '%s' "$gu_sig" > "$guest_files_hash_file" || true
  gu_bumped=0
  while [ "$gu_bumped" -lt "$gu_upload_count" ]; do
    bump_counter guest_files_uploaded
    gu_bumped=$((gu_bumped + 1))
  done
  overlay_note_event g2h files "$gu_first_upload_base" "$gu_upload_bytes" ok "" done
  rm -f "$gu_work_file" "$gu_work2_file" 2>/dev/null || true
  return 0
}

# Uploads a PNG pasteboard image (no files) when the captured bytes changed
# since the last successful upload.
sync_guest_image() {
  # Policy gate first: a forbidden image kind must not even pay the
  # bounded osascript capture below.
  guest_upload_allowed image || return 0
  # No `clipboard info` pre-check: pasteboards written through AppKit may
  # not advertise a PNGf class there. Asking for the PNG representation
  # directly (below) answers missing value when there is none.
  rm -f "$guest_png_tmp_file" || true
  # AppKit capture: the `… as «class PNGf»` idiom does not compile on
  # current macOS, and the two-argument bitmap conversion selector is
  # rejected by the AppleScript parser too. Ask the pasteboard for its
  # PNG representation; when only TIFF is offered (AppKit NSImage writes
  # TIFF first), save that and let `sips` convert below.
  # Bounded (10s): a pasteboard owned by a hung app makes dataForType:
  # block indefinitely; the missing output file reads as "no image"
  # below, as before.
  run_osascript_bounded 10 "$osa_out_file" "$osa_err_file" "$guest_png_tmp_file" <<'APPLESCRIPT'
use framework "AppKit"
on run argv
    set pb to current application's NSPasteboard's generalPasteboard()
    set pngData to pb's dataForType:(current application's NSPasteboardTypePNG)
    if pngData is missing value then
        set pngData to pb's dataForType:(current application's NSPasteboardTypeTIFF)
    end if
    if pngData is not missing value then
        pngData's writeToFile:(item 1 of argv) atomically:true
    end if
end run
APPLESCRIPT
  if [ -f "$guest_png_tmp_file" ]; then
    case "$(head -c 2 "$guest_png_tmp_file" 2>/dev/null || true)" in
      II|MM)
        run_bounded 10 /dev/null /dev/null "" sips -s format png "$guest_png_tmp_file" \
          --out "${guest_png_tmp_file}.png" \
          && mv "${guest_png_tmp_file}.png" "$guest_png_tmp_file" 2>/dev/null || true
        ;;
    esac
  fi
  [ -f "$guest_png_tmp_file" ] || return 0
  guest_image_size="$(wc -c < "$guest_png_tmp_file" 2>/dev/null | tr -d ' ' || true)"
  case "$guest_image_size" in
    ''|*[!0-9]*) return 0 ;;
  esac
  if [ "$guest_image_size" -eq 0 ] || [ "$guest_image_size" -gt 16777216 ]; then
    return 0
  fi
  guest_image_sig="$(file_checksum "$guest_png_tmp_file")"
  [ -n "$guest_image_sig" ] || return 0
  stored_image_sig="$(cat "$guest_image_hash_file" 2>/dev/null || true)"
  if [ "$guest_image_sig" = "$stored_image_sig" ]; then
    return 0
  fi
  if retry_backed_off "$guest_image_retry_file" "$guest_image_sig"; then
    return 0
  fi
  overlay_transfer_set g2h image image 1 1 0 "$guest_image_size"
  bridge_post_file_bg "${url}/clipboard/image" "$guest_png_tmp_file" 120
  transfer_wait_bg ""
  tw_rc=$?
  overlay_transfer_clear
  if [ "$tw_rc" -eq 2 ]; then
    # Cancelled: remember this capture so it is not resent unprompted;
    # a different image (different checksum) uploads normally.
    printf '%s' "$guest_image_sig" > "$guest_image_hash_file" || true
    overlay_last_error="cancelled"
    overlay_note_event g2h image image "$guest_image_size" failed cancelled done
  elif [ "$tw_rc" -eq 0 ]; then
    printf '%s' "$guest_image_sig" > "$guest_image_hash_file" || true
    clear_retry_record "$guest_image_retry_file" "$guest_image_sig"
    overlay_note_event g2h image image "$guest_image_size" ok "" done
  else
    record_retry_after "$guest_image_retry_file" "$guest_image_sig"
    overlay_last_error="upload-failed"
    overlay_note_event g2h image image "$guest_image_size" failed upload-failed done
  fi
  return 0
}

# Guest-to-host typed sync, best effort and fully guarded: a file
# pasteboard wins over an image pasteboard, anything else is left to the
# legacy text loop. Files downloaded by apply_typed_from_host live under
# ~/ReimsClipboard-<id>/ and are never re-uploaded (filtered inside
# sync_guest_files).
sync_guest_typed() {
  guest_file_path=""
  clip_has_files=0
  # Neither typed kind may upload: skip the detection probe entirely
  # (the legacy text block's own policy gate still protects its path).
  if ! guest_upload_allowed files && ! guest_upload_allowed image; then
    return 0
  fi
  # Detection via pasteboard_change_probe: line 1 is the pasteboard
  # changeCount, lines 2.. are ALL file-URL paths (a multi-file copy
  # uploads every file, not just the first). Each NSURL path is already
  # a decoded POSIX path, so no percent-decoding happens shell-side (a
  # name like "a, b.txt" or "отчёт.pdf" survives intact; only a literal
  # newline in a path would split lines, as everywhere in this relay).
  guest_probe_out="$(pasteboard_change_probe files)"
  detect_rc=$?
  guest_change_count=""
  printf '' > "$guest_files_list_file" || true
  if [ "$detect_rc" -eq 0 ] && [ -n "$guest_probe_out" ]; then
    guest_change_count="$(printf '%s' "$guest_probe_out" | head -n 1)"
    printf '%s\n' "$guest_probe_out" | tail -n +2 > "$guest_files_list_file" 2>/dev/null || true
  fi
  if [ "$detect_rc" -ne 0 ]; then
    # Detection failed this tick (timeout 124 or any other error): the
    # pasteboard type is unknown. Assume files (the safe legacy guard)
    # and skip the image capture, which would risk a second long hang on
    # the same wedged owner. clip_has_files is refreshed next tick.
    clip_has_files=1
    return 0
  fi
  guest_file_path="$(head -n 1 "$guest_files_list_file" 2>/dev/null || true)"
  if [ -n "$guest_file_path" ]; then
    clip_has_files=1
  fi
  if [ -n "$guest_file_path" ]; then
    sync_guest_files "$guest_change_count" || true
    return 0
  fi
  sync_guest_image || true
  return 0
}

# --- Shared-folder roots: canonical symlink -> mount node | sync dir ---------
# Each root (the default share plus named folders) has two backing dirs
# under the state dir: a mount node the kernel WebDAV mount attaches to,
# and a plain directory the HTTP sync keeps in step. The canonical path
# the user sees (~/ReimsShare, ~/ReimsShare-<id>) is a symlink flipped
# atomically between them: live mount when healthy, sync dir otherwise.
# Mode per root is persisted in mount-mode-<id> ("webdav" | "sync").

root_link_path() {
  if [ "$1" = "share" ]; then printf '%s' "$HOME/ReimsShare"; else printf '%s' "$HOME/ReimsShare-$1"; fi
}

root_node_path() {
  if [ "$1" = "share" ]; then printf '%s' "${state_dir}/mount-node"; else printf '%s' "${state_dir}/mount-node-$1"; fi
}

root_sync_path() {
  if [ "$1" = "share" ]; then printf '%s' "${state_dir}/share-sync"; else printf '%s' "${state_dir}/share-sync-$1"; fi
}

root_dav_path() {
  if [ "$1" = "share" ]; then printf '%s' "/dav"; else printf '%s' "/davf/$1"; fi
}

root_mode() {
  root_mode_value="$(cat "${state_dir}/mount-mode-$1" 2>/dev/null || true)"
  case "$root_mode_value" in
    webdav|sync) printf '%s' "$root_mode_value" ;;
    *) printf 'sync' ;;
  esac
}

set_root_mode() {
  printf '%s' "$2" > "${state_dir}/mount-mode-$1" 2>/dev/null || true
}

link_root() {
  # $1 = root id, $2 = target dir. Repoints the canonical symlink.
  # BSD mv must not be used for the swap: with a symlink-to-directory
  # destination it moves the new link INTO the pointed directory instead
  # of replacing the link itself (verified live). `ln -sfn` (-n = never
  # dereference the destination) replaces the link itself.
  root_link_target="$(root_link_path "$1")"
  if [ -e "$root_link_target" ] && [ ! -L "$root_link_target" ]; then
    return 1
  fi
  ln -sfn "$2" "$root_link_target" 2>/dev/null || return 1
}

ensure_root_layout() {
  # $1 = root id. Creates backing dirs, migrates a legacy real directory
  # at the link path into the sync dir, and points the link per mode.
  # Returns 1 (without removing the legacy dir or flipping the link)
  # when a legacy migration conflicts or fails; callers then skip this
  # root for the tick instead of running split-brain.
  root_node="$(root_node_path "$1")"
  root_sync="$(root_sync_path "$1")"
  root_link="$(root_link_path "$1")"
  mkdir -p "$root_node" "$root_sync" 2>/dev/null || true
  if [ -d "$root_link" ] && [ ! -L "$root_link" ]; then
    if is_mounted "$root_link"; then
      # Legacy layout still mounted at the canonical path: leave it be;
      # the flip happens after the mount goes away.
      return 0
    fi
    # Merge only missing top-level entries into the sync dir (moving the
    # CONTENTS, not the directory, so nothing nests a level deep). Any
    # entry present on both sides is a conflict: abort before moving
    # anything, keep the legacy dir, and do not flip.
    mig_list="$(mktemp "${state_dir}/migrate.XXXXXX" 2>/dev/null || true)"
    [ -n "$mig_list" ] || return 1
    if ! find "$root_link" -mindepth 1 -maxdepth 1 -print > "$mig_list" 2>/dev/null; then
      rm -f "$mig_list" 2>/dev/null || true
      return 1
    fi
    mig_entry=""
    while IFS= read -r mig_entry || [ -n "$mig_entry" ]; do
      [ -n "$mig_entry" ] || continue
      mig_name="${mig_entry##*/}"
      if [ -e "${root_sync}/${mig_name}" ] || [ -L "${root_sync}/${mig_name}" ]; then
        rm -f "$mig_list" 2>/dev/null || true
        return 1
      fi
    done < "$mig_list"
    while IFS= read -r mig_entry || [ -n "$mig_entry" ]; do
      [ -n "$mig_entry" ] || continue
      if ! mv "$mig_entry" "${root_sync}/" 2>/dev/null; then
        rm -f "$mig_list" 2>/dev/null || true
        return 1
      fi
    done < "$mig_list"
    rm -f "$mig_list" 2>/dev/null || true
    # Remove the legacy dir only once it is verified empty.
    if [ -n "$(ls -A "$root_link" 2>/dev/null)" ]; then
      return 1
    fi
    rmdir "$root_link" 2>/dev/null || return 1
  fi
  if [ -L "$root_link" ] || [ ! -e "$root_link" ]; then
    if [ "$(root_mode "$1")" = "webdav" ]; then
      link_root "$1" "$root_node" || return 1
    else
      link_root "$1" "$root_sync" || return 1
    fi
  fi
  if [ "$1" = "share" ] && [ -d "$HOME/Desktop" ] && [ ! -e "$HOME/Desktop/ReimsShare" ]; then
    ln -s "$root_link" "$HOME/Desktop/ReimsShare" 2>/dev/null || true
  fi
  return 0
}

# One credential-descriptor field: big-endian u32 byte length + raw bytes.
# mount_webdav -a reads five of these (user, password, proxy user, proxy
# password, TLS blob) from a seekable fd and rejects fields >= 256 bytes.
cred_field() {
  # The three zero bytes ride in the format string; the length goes
  # through %b as \0NNN (backslash-zero plus three octal digits). Merging
  # both into one %b argument would let the length digits extend the
  # last \000 escape and print literally instead of as one byte.
  cred_len="$(printf '%s' "$1" | wc -c | tr -d ' ')"
  printf '\000\000\000%b' "\\0$(printf '%03o' "$cred_len")"
  printf '%s' "$1"
}

mount_webdav_fd3() {
  # $1 = root id. Presents the bridge token as the descriptor password
  # (user "reims"): a non-empty password sidesteps empty-password auth
  # retries, and a token containing ':' still matches the bridge's
  # password comparison. The descriptor file is unlinked while open, so
  # no pathname to the secret ever exists after the mount starts.
  [ "${#token}" -lt 256 ] || return 1
  mount_node="$(root_node_path "$1")"
  cred_tmp="$(mktemp "${state_dir}/dav-cred.XXXXXX")" || return 1
  {
    cred_field "reims"
    cred_field "$token"
    cred_field ""
    cred_field ""
    cred_field ""
  } > "$cred_tmp" || { rm -f "$cred_tmp"; return 1; }
  exec 3<>"$cred_tmp"
  rm -f "$cred_tmp"
  # Bounded attempt: against a dead bridge mount_webdav can hang in
  # connect retries far past any useful wait, stalling the whole relay
  # loop. Delegate to run_bounded at 20s (the wrapper execs the agent,
  # so the pid killed on timeout is the agent itself). fd 3 stays open
  # in this shell for the whole run_bounded call and is inherited by the
  # agent child, so the unlink-while-open descriptor lives exactly as
  # long as the attempt; it is closed on return here, timeout or not.
  run_bounded 20 /dev/null /dev/null "" mount_webdav -S -a 3 -o nobrowse \
    "${url}$(root_dav_path "$1")" "$mount_node"
  mount_rc=$?
  exec 3<&-
  if [ "$mount_rc" -eq 124 ]; then
    return 1
  fi
  return "$mount_rc"
}

probe_mount_live() {
  # $1 = mount node. Returns 0 when a directory listing completes within
  # ~6s (the 5s bound plus run_bounded's ~1s TERM grace); a dead
  # webdavfs mount hangs ls forever instead of erroring, so
  # the probe delegates to run_bounded 5. The ls runs directly (no
  # subshell parens) so the kill reaches it, and the wait reaps it
  # instead of leaking a zombie per failed probe. run_bounded's 124
  # timeout maps back to this probe's plain failure (1).
  run_bounded 5 /dev/null /dev/null "" ls "$1"
  probe_rc=$?
  if [ "$probe_rc" -eq 124 ]; then
    return 1
  fi
  return "$probe_rc"
}

# --- Hardlink file locks, mkdir mutex and sync-lock handle -------------------

# Hardlink-file locks shared by the background sync pass, the mount-drain
# passes and the background mount tick: owners must never overlap on the
# same state files. The lock path is a FILE holding "<pid> <token>",
# published atomically by writing a unique temp file in the same directory
# and hardlinking it onto the lock path (`ln` fails when the path exists).
# Ownership is written by the lock holder itself (never by a parent racing
# its $!): background workers generate their own token and pid and acquire
# the lock as their first action, so a contended loser fails after one
# mutex-acquire + sample round trip and parents never write lock files.
# After a successful publish the temp name is unlinked;
# the lockfile hardlink keeps the inode and its complete contents.
# A missing or unparseable pid fails safe (treated as held): publication
# via temp+hardlink is atomic, so a live lockfile's contents are complete.
#
# Stale takeover and release are serialized by a short-lived mkdir mutex
# ("<lock>.mutex") ON THE MUTEX-HELD PATH: try_lock's sample -> rename ->
# placeholder -> verify/restore sequence and release_lock's token check
# -> rm both run inside it there. The documented exceptions are
# release_lock's mutexless claim-by-rename fallback (when the mutex is
# stuck) and mutex stealing itself, both detailed under "Residual risk"
# below. On the mutex-held path, a contender delayed between sampling a
# dead generation and renaming it cannot displace a live successor: the
# sample is taken inside the mutex, and a successor that acquired
# meanwhile is seen on the re-read inside the mutex and makes the
# contender abandon the attempt untouched. Takeover's destructive steps
# (sampling, the rename-aside, the placeholder publish) run only under
# the mutex — a failed mutex acquire fails the attempt — while stealing
# a stale mutex aside is pathname-based, as documented below. The
# claimant hardlinks its own temp file onto the lock path as a
# placeholder right after the rename, then verifies the claimed trash
# contents/token against the generation sampled inside the mutex. A
# match means the dead file was claimed: trash removed, placeholder
# stands. A placeholder publish failure means a fresh owner won the gap
# (possible only via the lock-free fast publish of a racing try_lock):
# the (dead) trash is removed and the live file is left alone. A
# mismatch is defense-in-depth: while the mutex is held and no steal is
# in flight it should not occur, because every takeover step is
# serialized — if it somehow does, a still-live trash generation is
# renamed back over the placeholder (atomic replace restoring the
# successor) and the attempt fails, while a dead one leaves the
# placeholder as a clean acquisition. As a final belt the lockfile
# token is re-read and compared with ours before success is returned.
# Residual risk is confined to the fallbacks: release_lock's
# claim-by-rename fallback when the mutex is stuck (atomic mv + token
# verify + restore-via-ln-if-path-free, never an mv onto a possibly
# occupied path), and mutex
# stealing itself (dead owner pid, or an empty/non-numeric garbage pid
# file whose sampled directory identity -- device, inode and mtime from
# stat -f '%d %i %m' -- is over 5s old), which is pathname-based. Both
# steals sample that identity before the decision and re-stat
# immediately before the move-aside, stealing only when the identity
# and the pid file are identical to the sample (and, for the garbage
# case, still aged over 5s); that closes the empty==empty recheck hole
# (two different holders both reading an empty pid file). A residual
# pathname TOCTOU between the final stat and the mv, and theoretical
# inode+mtime reuse, remain: pure sh cannot make a steal atomic
# against a brand-new holder.
lock_mutex_acquire() {
  # $1 = lock file path, $2 = max spin tries at 0.1s (default 30, ~3s;
  # release_lock passes 100 for a ~10s budget before degrading). The
  # owner pid (via self_pid) is written inside the mutex dir. An empty
  # or non-numeric self pid fails immediately, mirroring try_lock: spinning
  # without an identity could never prove ownership at release time.
  # Nested acquire fails fast: this shell already holds a mutex (for
  # this lock or a different one), so re-acquiring would lose the outer
  # held record and strand the outer mutex dir. The held slot is left
  # completely untouched on that path, and every failure below clears
  # the held slot only when this call set it (the slot is assigned
  # after the guard and the pid check, never before).
  if [ -n "$lock_mutex_held_for" ]; then
    return 1
  fi
  lock_mutex_dir="${1}.mutex"
  lock_mutex_max_tries="${2:-30}"
  self_pid
  lock_mutex_owner_pid="$self_pid_value"
  case "$lock_mutex_owner_pid" in
    ''|*[!0-9]*)
      return 1
      ;;
  esac
  lock_mutex_held_for="$1"
  lock_mutex_tries=0
  while [ "$lock_mutex_tries" -lt "$lock_mutex_max_tries" ]; do
    if mkdir "$lock_mutex_dir" 2>/dev/null; then
      printf '%s' "$lock_mutex_owner_pid" > "${lock_mutex_dir}/pid" 2>/dev/null || true
      # Record the held pid only after cat-back verification: a failed
      # or torn pid write must never read back as ownership.
      lock_mutex_verify_pid="$(cat "${lock_mutex_dir}/pid" 2>/dev/null || true)"
      if [ "$lock_mutex_verify_pid" = "$lock_mutex_owner_pid" ]; then
        lock_mutex_held_pid="$lock_mutex_owner_pid"
        return 0
      fi
      rm -f "${lock_mutex_dir}/pid" 2>/dev/null || true
      rmdir "$lock_mutex_dir" 2>/dev/null || true
    else
      lock_mutex_existing_pid=""
      if [ -f "${lock_mutex_dir}/pid" ]; then
        lock_mutex_existing_pid="$(cat "${lock_mutex_dir}/pid" 2>/dev/null || true)"
      fi
      lock_mutex_steal=0
      lock_mutex_needs_stat=0
      # Sample the full directory identity (device, inode, mtime)
      # BEFORE the steal decision, on BOTH the dead-pid and the
      # empty/garbage branches, so the recheck below can unify them.
      lock_mutex_stat_sample="$(stat -f '%d %i %m' "$lock_mutex_dir" 2>/dev/null || true)"
      case "$lock_mutex_existing_pid" in
        ''|*[!0-9]*)
          # Empty/garbage pid: derive the age from that same sample's
          # mtime field; only an aged-over-5s identity is stealable.
          lock_mutex_needs_stat=1
          lock_mutex_mtime="${lock_mutex_stat_sample##* }"
          case "$lock_mutex_mtime" in
            ''|*[!0-9]*) ;;
            *)
              if [ $(( $(date +%s) - lock_mutex_mtime )) -gt 5 ]; then
                lock_mutex_steal=1
              fi
              ;;
          esac
          ;;
        *)
          if ! kill -0 "$lock_mutex_existing_pid" 2>/dev/null; then
            lock_mutex_steal=1
          fi
          ;;
      esac
      if [ "$lock_mutex_steal" -eq 1 ]; then
        lock_mutex_recheck_pid=""
        if [ -f "${lock_mutex_dir}/pid" ]; then
          lock_mutex_recheck_pid="$(cat "${lock_mutex_dir}/pid" 2>/dev/null || true)"
        fi
        lock_mutex_steal_ok=0
        if [ "$lock_mutex_recheck_pid" = "$lock_mutex_existing_pid" ]; then
          # Re-stat immediately before the mv: steal only when the
          # identity is identical to the decision-time sample (and,
          # for the garbage branch, still aged over 5s). Two successive
          # empty pid files from different directories therefore never
          # compare equal here, and a dead-pid holder replaced under
          # the same pathname compares unequal on pid or identity.
          lock_mutex_stat_recheck="$(stat -f '%d %i %m' "$lock_mutex_dir" 2>/dev/null || true)"
          if [ "$lock_mutex_stat_recheck" = "$lock_mutex_stat_sample" ] \
              && [ -n "$lock_mutex_stat_recheck" ]; then
            if [ "$lock_mutex_needs_stat" -eq 1 ]; then
              lock_mutex_recheck_mtime="${lock_mutex_stat_recheck##* }"
              case "$lock_mutex_recheck_mtime" in
                ''|*[!0-9]*) ;;
                *)
                  if [ $(( $(date +%s) - lock_mutex_recheck_mtime )) -gt 5 ]; then
                    lock_mutex_steal_ok=1
                  fi
                  ;;
              esac
            else
              lock_mutex_steal_ok=1
            fi
          fi
        fi
        if [ "$lock_mutex_steal_ok" -eq 1 ]; then
          lock_mutex_trash="${lock_mutex_dir}.trash-${lock_mutex_owner_pid}-${lock_mutex_existing_pid}-${lock_mutex_tries}"
          if mv "$lock_mutex_dir" "$lock_mutex_trash" 2>/dev/null; then
            rm -rf "$lock_mutex_trash" 2>/dev/null || true
            lock_mutex_tries=$((lock_mutex_tries + 1))
            continue
          fi
        fi
      fi
    fi
    sleep 0.1
    lock_mutex_tries=$((lock_mutex_tries + 1))
  done
  lock_mutex_held_for=""
  lock_mutex_held_pid=""
  return 1
}

lock_mutex_release() {
  # $1 = lock file path. Removes the mutex dir only while its pid file
  # still names the pid recorded by lock_mutex_acquire in this shell.
  lock_mutex_rel_dir="${1}.mutex"
  if [ "$lock_mutex_held_for" = "$1" ]; then
    lock_mutex_rel_pid=""
    if [ -f "${lock_mutex_rel_dir}/pid" ]; then
      lock_mutex_rel_pid="$(cat "${lock_mutex_rel_dir}/pid" 2>/dev/null || true)"
    fi
    # rmdir only on an exact held-pid match: an empty/unset held pid
    # never removes the directory (no bypass), it is left for the
    # aged-steal rules to reclaim.
    if [ -n "$lock_mutex_held_pid" ] && [ "$lock_mutex_rel_pid" = "$lock_mutex_held_pid" ]; then
      rm -f "${lock_mutex_rel_dir}/pid" 2>/dev/null || true
      rmdir "$lock_mutex_rel_dir" 2>/dev/null || true
    fi
    lock_mutex_held_for=""
    lock_mutex_held_pid=""
  fi
  return 0
}

sweep_reltrash() {
  # $1 = lock file path. Caller must hold the mutex for $1. Resolves
  # lockfiles stranded in "${1}.reltrash-*" when a release_lock
  # fallback process died after its claim-by-rename mv but before it
  # could restore or delete the displaced file: if the lock path is
  # free and the stranded pid is alive, restore it via ln (hardlink
  # publish, never an mv onto a possibly occupied path) and remove the
  # trash name; if the path is free and the pid is dead, remove the
  # trash; if the path is occupied, the displaced generation is
  # already superseded by the occupant and the trash is removed.
  sweep_lock="$1"
  for sweep_trash in "${sweep_lock}".reltrash-*; do
    [ -e "$sweep_trash" ] || continue
    [ -f "$sweep_trash" ] || continue
    if [ -e "$sweep_lock" ] || [ -L "$sweep_lock" ]; then
      rm -f "$sweep_trash" 2>/dev/null || true
      continue
    fi
    sweep_contents="$(cat "$sweep_trash" 2>/dev/null || true)"
    sweep_pid="${sweep_contents%% *}"
    sweep_alive=0
    case "$sweep_pid" in
      ''|*[!0-9]*) ;;
      *) if kill -0 "$sweep_pid" 2>/dev/null; then sweep_alive=1; fi ;;
    esac
    if [ "$sweep_alive" -eq 1 ]; then
      if ln "$sweep_trash" "$sweep_lock" 2>/dev/null; then
        rm -f "$sweep_trash" 2>/dev/null || true
      elif [ -e "$sweep_lock" ] || [ -L "$sweep_lock" ]; then
        # Lost the ln race to a newer successor: superseded, remove.
        rm -f "$sweep_trash" 2>/dev/null || true
      fi
    else
      rm -f "$sweep_trash" 2>/dev/null || true
    fi
  done
}

try_lock() {
  # $1 = lock file path, $2 = ownership token, $3 = owner pid (optional;
  # defaults to this shell's own pid via self_pid). An empty or
  # non-numeric owner pid fails safe: never default to the parent pid.
  lock_file="$1"
  lock_token="$2"
  lock_owner_pid="${3:-}"
  if [ -z "$lock_owner_pid" ]; then
    self_pid
    lock_owner_pid="$self_pid_value"
  fi
  case "$lock_owner_pid" in
    ''|*[!0-9]*) return 1 ;;
  esac
  lock_tmp="$(mktemp "${lock_file}.tmp.XXXXXX" 2>/dev/null || true)"
  if [ -z "$lock_tmp" ]; then
    lock_tmp="${lock_file}.tmp-${lock_token}"
  fi
  if ! printf '%s %s\n' "$lock_owner_pid" "$lock_token" > "$lock_tmp" 2>/dev/null; then
    rm -f "$lock_tmp" 2>/dev/null || true
    return 1
  fi
  # Fast publish (first hardlink site): uncontended acquisition.
  if ln "$lock_tmp" "$lock_file" 2>/dev/null; then
    rm -f "$lock_tmp" 2>/dev/null || true
    return 0
  fi
  # Contended: retry and any stale takeover run serialized under the
  # "${lock_file}.mutex" mutex. Without it the attempt fails safe — no
  # takeover is attempted.
  if ! lock_mutex_acquire "$lock_file"; then
    rm -f "$lock_tmp" 2>/dev/null || true
    return 1
  fi
  # Inside the mutex: sweep any stranded release-fallback trash first
  # (a restored successor is then seen as live below), then re-read the
  # lockfile and re-run the dead check before any rename, so a successor
  # that acquired while this attempt waited for the mutex is seen as
  # live and left untouched.
  sweep_reltrash "$lock_file"
  lock_contents="$(cat "$lock_file" 2>/dev/null || true)"
  lock_pid="${lock_contents%% *}"
  lock_sampled_token="$(printf '%s' "$lock_contents" | awk '{print $2}')"
  lock_takeover=1
  case "$lock_pid" in
    ''|*[!0-9]*)
      if [ -e "$lock_file" ] || [ -L "$lock_file" ]; then
        rm -f "$lock_tmp" 2>/dev/null || true
        lock_mutex_release "$lock_file"
        return 1
      fi
      # Lockfile vanished (released while waiting): retry publish below.
      lock_takeover=0
      ;;
    *)
      if kill -0 "$lock_pid" 2>/dev/null; then
        rm -f "$lock_tmp" 2>/dev/null || true
        lock_mutex_release "$lock_file"
        return 1
      fi
      ;;
  esac
  lock_trash="${lock_file}.trash-${lock_token}"
  if [ "$lock_takeover" -eq 1 ]; then
    if ! mv "$lock_file" "$lock_trash" 2>/dev/null; then
      rm -f "$lock_tmp" 2>/dev/null || true
      lock_mutex_release "$lock_file"
      return 1
    fi
  fi
  # Retry publish when no takeover was needed, placeholder publish
  # right after the rename when it was (second hardlink site).
  lock_held=0
  if ln "$lock_tmp" "$lock_file" 2>/dev/null; then
    lock_held=1
  fi
  rm -f "$lock_tmp" 2>/dev/null || true
  lock_result=1
  if [ "$lock_takeover" -eq 0 ]; then
    if [ "$lock_held" -eq 1 ]; then
      lock_result=0
    fi
  elif [ "$lock_held" -ne 1 ]; then
    # Placeholder lost to a fresh owner in the gap: the trash is the
    # generation sampled dead above, so remove it and leave the live
    # lockfile exactly as it is (renaming the dead trash back over it
    # would replace the fresh owner's lockfile).
    rm -f "$lock_trash" 2>/dev/null || true
  else
    lock_trash_contents="$(cat "$lock_trash" 2>/dev/null || true)"
    lock_trash_token="$(printf '%s' "$lock_trash_contents" | awk '{print $2}')"
    if [ "$lock_trash_token" = "$lock_sampled_token" ] && [ "$lock_trash_contents" = "$lock_contents" ]; then
      rm -f "$lock_trash" 2>/dev/null || true
      lock_result=0
    else
      # Defense-in-depth: while the mutex is held and no steal is in
      # flight this mismatch should not occur, because every takeover
      # step is serialized. If it somehow does, a live displaced
      # generation is restored over the placeholder; a dead one leaves
      # the placeholder as ours.
      lock_trash_pid="${lock_trash_contents%% *}"
      lock_trash_alive=0
      case "$lock_trash_pid" in
        ''|*[!0-9]*) ;;
        *) if kill -0 "$lock_trash_pid" 2>/dev/null; then lock_trash_alive=1; fi ;;
      esac
      if [ "$lock_trash_alive" -eq 1 ]; then
        if ! mv "$lock_trash" "$lock_file" 2>/dev/null; then
          rm -f "$lock_trash" 2>/dev/null || true
        fi
      else
        rm -f "$lock_trash" 2>/dev/null || true
        lock_result=0
      fi
    fi
  fi
  # Final belt, still inside the mutex: the lockfile must carry our
  # token before this attempt may report acquisition.
  if [ "$lock_result" -eq 0 ]; then
    lock_final_contents="$(cat "$lock_file" 2>/dev/null || true)"
    lock_final_token="$(printf '%s' "$lock_final_contents" | awk '{print $2}')"
    if [ "$lock_final_token" != "$lock_token" ]; then
      lock_result=1
    fi
  fi
  lock_mutex_release "$lock_file"
  if [ "$lock_result" -eq 0 ]; then return 0; else return 1; fi
}

release_lock() {
  # $1 = lock file path, $2 = ownership token. Primary (mutex-held)
  # path: the token check and the rm run inside the same mutex that
  # serializes takeovers, so ON THAT PATH a stale owner cannot delete a
  # successor's lock: by the time the mutex is held, a takeover has
  # either finished (placeholder token differs, no rm) or has not
  # started (our token still stands). The mutex spin budget here is
  # ~10s (100 tries), far beyond any real critical section
  # (milliseconds: forked cat/awk inside try_lock/release_lock). Only a
  # holder wedged that long (SIGSTOP-class pathology) reaches the
  # mutexless fallback below, whose guarantees are the claim-by-rename
  # ones: an atomic mv of the lockfile to a unique trash name, token
  # verify of the moved file, delete only on our token, and on mismatch
  # a restore via ln (see below) — never an mv onto a possibly occupied
  # path. There is no mutex-held guarantee on the fallback path.
  if lock_mutex_acquire "$1" 100; then
    # Resolve any stranded fallback trash first (see sweep_reltrash):
    # a restored live successor then fails the token check below and
    # is preserved; a stranded copy of our own generation matches the
    # token and is removed by the check as intended.
    sweep_reltrash "$1"
    lock_release_contents="$(cat "$1" 2>/dev/null || true)"
    lock_release_token="$(printf '%s' "$lock_release_contents" | awk '{print $2}')"
    if [ -n "$2" ] && [ "$lock_release_token" = "$2" ]; then
      rm -f "$1" 2>/dev/null || true
    fi
    lock_mutex_release "$1"
    return 0
  fi
  [ -n "$2" ] || return 0
  self_pid
  # Unique trash name: sanitized token fragment + owner pid via an
  # mktemp template (uniquely reserved by mktemp itself). Never a bare
  # "x-$$" pid fallback, which would collapse distinct releasers in
  # forked workers sharing the main shell's $$ onto one name.
  lock_release_token_frag="$(printf '%s' "$2" | tr -cd 'A-Za-z0-9._-' | cut -c1-32)"
  [ -n "$lock_release_token_frag" ] || lock_release_token_frag="tok"
  lock_release_trash="$(mktemp "${1}.reltrash-${self_pid_value:-nopid}-${lock_release_token_frag}.XXXXXX" 2>/dev/null || true)"
  if [ -z "$lock_release_trash" ]; then
    lock_release_trash="${1}.reltrash-${self_pid_value:-nopid}-${lock_release_token_frag}-$(date +%s)-$$"
  fi
  if mv "$1" "$lock_release_trash" 2>/dev/null; then
    lock_release_token="$(awk '{print $2}' "$lock_release_trash" 2>/dev/null || true)"
    if [ "$lock_release_token" = "$2" ]; then
      rm -f "$lock_release_trash" 2>/dev/null || true
    elif ln "$lock_release_trash" "$1" 2>/dev/null; then
      # Restored via hardlink: ln fails when the path is occupied, so
      # this can never rename-replace a successor that ln'd in the gap.
      rm -f "$lock_release_trash" 2>/dev/null || true
    elif [ -e "$1" ] || [ -L "$1" ]; then
      # Path occupied by a NEWER successor generation: the displaced
      # file in trash is the older, already-superseded generation, so
      # removing it is correct. The true guarantee is only this: the
      # ln restore never replaces the successor's lockfile; only
      # superseded displaced copies are removed.
      rm -f "$lock_release_trash" 2>/dev/null || true
    fi
    # else: path still free but ln failed for another reason — leave
    # the trash in place; the next mutex-held try_lock/release_lock
    # sweeps it via sweep_reltrash instead of losing the only copy.
  fi
  return 0
}

sync_lock="${state_dir}/sync.lock"

try_sync_lock() {
  # Same-process acquisition (mount-tick drains): the token is kept in
  # sync_lock_token so release_sync_lock can prove ownership. A failed
  # attempt clears it, so a later release can never act on a stale token.
  new_lock_token
  sync_lock_token="$lock_token_value"
  self_pid
  if try_lock "$sync_lock" "$sync_lock_token" "$self_pid_value"; then
    return 0
  fi
  sync_lock_token=""
  return 1
}

release_sync_lock() {
  release_lock "$sync_lock" "$sync_lock_token"
  sync_lock_token=""
}

# --- Mount tick: probe, flip roots and drain sync dirs -----------------------

mount_tick_root() {
  # $1 = root id. Keeps the root in its healthy mode: live mount with a
  # responsive listing, else HTTP sync behind the same canonical link.
  mount_node="$(root_node_path "$1")"
  mount_sync="$(root_sync_path "$1")"
  mount_fail_file="${state_dir}/mount-probe-$1.count"
  mount_attempt_file="${state_dir}/mount-attempt-$1"
  mkdir -p "$mount_node" "$mount_sync" 2>/dev/null || true
  if is_mounted "$mount_node"; then
    if probe_mount_live "$mount_node"; then
      printf '0' > "$mount_fail_file" 2>/dev/null || true
      if [ "$(root_mode "$1")" != "webdav" ]; then
        # Fresh mount: drain the sync dir first so edits made during the
        # fallback are uploaded before the link flips to the live mount.
        # Under the shared sync lock: if the background pass is draining
        # this root right now, stay in sync mode and retry next tick.
        # The lock is held across set_root_mode + link_root and released
        # only after publish, matching the sweep: the background pass
        # can never sync this root against the pre-flip mode/link.
        if ! try_sync_lock; then
          return 0
        fi
        sync_one_root "$1" "$mount_sync" || true
        set_root_mode "$1" webdav
        link_root "$1" "$mount_node" || true
        release_sync_lock
        return 0
      fi
      link_root "$1" "$mount_node" || true
      return 0
    fi
    mount_fails="$(read_number_file "$mount_fail_file" 0)"
    mount_fails=$((mount_fails + 1))
    printf '%s' "$mount_fails" > "$mount_fail_file" 2>/dev/null || true
    # Two strikes in a row and the mount is wedged by definition (a
    # listing that hangs twice at 5s is not "slow under load"): tear it
    # down even when the bridge is reachable again — a stale-session
    # mount against a restarted bridge would otherwise hang forever
    # while the bridge looks healthy to every other probe.
    if [ "$mount_fails" -ge 2 ]; then
      umount -f "$mount_node" >/dev/null 2>&1 || \
        diskutil unmount force "$mount_node" >/dev/null 2>&1 || true
      if ! is_mounted "$mount_node"; then
        printf '0' > "$mount_fail_file" 2>/dev/null || true
        printf '%s' "$(date +%s)" > "$mount_attempt_file" 2>/dev/null || true
        set_root_mode "$1" sync
        link_root "$1" "$mount_sync" || true
      fi
    fi
    return 0
  fi
  # Not mounted: retry at most every five minutes so a bridge outage does
  # not spin mount attempts; the sync dir serves the canonical link now.
  mount_last="$(read_number_file "$mount_attempt_file" 0)"
  mount_now="$(date +%s)"
  # Clamp implausible stamps (future or absurdly long) to "never tried".
  if [ "${#mount_last}" -gt 12 ] || [ "$mount_last" -gt "$mount_now" ]; then
    mount_last=0
  fi
  if [ "$mount_last" != "0" ] && [ $((mount_now - mount_last)) -lt 300 ]; then
    if [ "$(root_mode "$1")" != "sync" ]; then set_root_mode "$1" sync; fi
    link_root "$1" "$mount_sync" || true
    return 0
  fi
  printf '%s' "$mount_now" > "$mount_attempt_file" 2>/dev/null || true
  if mount_webdav_fd3 "$1"; then
    # Drain under the shared lock before flipping; if the background
    # pass holds it, the mounted branch above drains next tick instead.
    # The lock is held across set_root_mode + link_root and released
    # only after publish (matching the fresh-mount branch above and
    # the sweep), so no pass observes the new mode with the old link.
    if try_sync_lock; then
      sync_one_root "$1" "$mount_sync" || true
      set_root_mode "$1" webdav
      printf '0' > "$mount_fail_file" 2>/dev/null || true
      link_root "$1" "$mount_node" || true
      release_sync_lock
    fi
  else
    set_root_mode "$1" sync
    link_root "$1" "$mount_sync" || true
  fi
}

# Fetches the named-folder list from the bridge into a state file. The
# list is NEVER read through the canonical ~/ReimsShare link: that link
# may point at a wedged mount whose listing hangs forever. Returns
# nonzero when the fetch fails; callers then skip named roots this tick
# (and skip the sweep) rather than acting on a stale list.
fetch_folders_file() {
  # Download to a unique temp in the same directory, then rename onto
  # the shared fetched file: concurrent fetchers (mount tick vs sync
  # worker, under different locks) can never expose a truncated list
  # to a reader (the sweep would unmount a live root on a mid-download
  # grep miss). Rename is atomic, so readers see complete old-or-new.
  # The suffix keeps the prescribed .tmp-$$ form and appends self_pid:
  # forked workers share the main shell's $$, so $$ alone would not be
  # unique between the two concurrent fetchers above. When self_pid
  # yields empty/non-numeric, fall back to a mktemp template instead
  # (uniquely named by mktemp itself; the download overwrites the empty
  # file mktemp created, and the rename below is still atomic). Only if
  # mktemp also fails does a date+counter+counter_src suffix remain
  # (counter_src is already "mount"/"sync" at both fetch call sites),
  # best-effort.
  self_pid
  folders_tmp_file=""
  case "$self_pid_value" in
    ''|*[!0-9]*)
      folders_tmp_file="$(mktemp "${folders_fetched_file}.tmp-XXXXXX" 2>/dev/null || true)"
      if [ -z "$folders_tmp_file" ]; then
        folders_tmp_counter=$((folders_tmp_counter + 1))
        folders_tmp_file="${folders_fetched_file}.tmp-$$-nopid-$(date +%s)-$folders_tmp_counter-${counter_src:-main}"
      fi
      ;;
    *)
      folders_tmp_file="${folders_fetched_file}.tmp-$$-$self_pid_value"
      ;;
  esac
  if ! bridge_download "${url}/dav/.reims-folders" "$folders_tmp_file"; then
    rm -f "$folders_tmp_file" 2>/dev/null || true
    return 1
  fi
  if ! mv "$folders_tmp_file" "$folders_fetched_file" 2>/dev/null; then
    rm -f "$folders_tmp_file" 2>/dev/null || true
    return 1
  fi
  return 0
}

sweep_removed_roots() {
  # $1 = fetched folders file. Unmount and unlink roots whose id
  # disappeared from .reims-folders. Sync dirs and sync state are kept:
  # removing a folder from the config must not delete the only copy of
  # its fallback files, and they become reachable again if the id returns.
  # Only ever called after a successful folders fetch (see above).
  # The unmount/unlink work runs under the shared sync lock: while the
  # background sync worker is draining a root, the sweep skips this tick
  # entirely (the next mount tick retries, and the sweep is idempotent)
  # instead of racing the worker's per-root pass.
  sweep_folders_file="$1"
  [ -f "$sweep_folders_file" ] || return 0
  if ! try_sync_lock; then
    return 0
  fi
  find "$state_dir" -maxdepth 1 -type d -name 'mount-node-*' 2>/dev/null | \
    while IFS= read -r node_dir || [ -n "$node_dir" ]; do
      removed_id="${node_dir##*/mount-node-}"
      if ! valid_root_id "$removed_id" || [ "$removed_id" = "share" ]; then
        continue
      fi
      if grep -qxF "$removed_id" "$sweep_folders_file" 2>/dev/null; then
        continue
      fi
      if is_mounted "$node_dir"; then
        umount -f "$node_dir" >/dev/null 2>&1 || \
          diskutil unmount force "$node_dir" >/dev/null 2>&1 || true
      fi
      # Still mounted after the attempts: retain mode/probe files and
      # the link so the next tick retries instead of losing the root.
      if is_mounted "$node_dir"; then
        continue
      fi
      removed_link="$(root_link_path "$removed_id")"
      if [ -L "$removed_link" ]; then
        rm -f "$removed_link" 2>/dev/null || true
      fi
      rmdir "$node_dir" 2>/dev/null || true
      rm -f "${state_dir}/mount-mode-${removed_id}" \
        "${state_dir}/mount-probe-${removed_id}.count" \
        "${state_dir}/mount-attempt-${removed_id}" 2>/dev/null || true
    done
  release_sync_lock
}

mount_tick_roots() {
  if ensure_root_layout share; then
    mount_tick_root share || true
  fi
  if fetch_folders_file; then
    folder_id=""
    while IFS= read -r folder_id || [ -n "$folder_id" ]; do
      if ! valid_root_id "$folder_id" || [ "$folder_id" = "share" ]; then
        continue
      fi
      if ensure_root_layout "$folder_id"; then
        mount_tick_root "$folder_id" || true
      fi
    done < "$folders_fetched_file"
    sweep_removed_roots "$folders_fetched_file" || true
  fi
}

mount_lock="${state_dir}/mount.lock"

maybe_start_mount_tick() {
  # Mount maintenance (probes up to 5s, drain sync passes) runs in the
  # background under its own lock: inline it stalls the 1s clipboard loop
  # whenever a mount wedges, which is exactly when the relay matters. The
  # child generates its own token+pid and acquires the lock as its first
  # action (a contended loser fails after one mutex-acquire + sample
  # round trip); the parent writes nothing. counter_src="mount" keeps
  # this subshell's outcome-counter bumps off the main/sync files.
  (
    counter_src="mount"
    new_lock_token
    mount_lock_token="$lock_token_value"
    self_pid
    if try_lock "$mount_lock" "$mount_lock_token" "$self_pid_value"; then
      mount_tick_roots
      release_lock "$mount_lock" "$mount_lock_token"
    fi
  ) >/dev/null 2>&1 &
}

# --- HTTP share sync fallback ------------------------------------------------
# When the kernel WebDAV mount is unavailable or unhealthy, each share
# folder's sync directory is kept in step over HTTP: the bridge manifest
# is diffed against per-root state, downloads/uploads go through the DAV
# endpoints, deletions propagate when the other side is unchanged, and
# the host wins when both sides changed since the last sync (counted in
# sync_conflicts). A root whose mount is live skips the pass: the mount
# already is the remote fs (and this pass drains the sync dir right
# before such a root flips back to the mount).
# State lines: b64rel TAB local_mtime TAB local_size TAB remote_mtime
# TAB remote_size. Filenames with newlines are not supported (the find
# walk and the manifest both key on lines).

url_encode_path() {
  encoded_path=""
  for byte_value in $(printf '%s' "$1" | od -An -tu1); do
    if { [ "$byte_value" -ge 48 ] && [ "$byte_value" -le 57 ]; } || \
       { [ "$byte_value" -ge 65 ] && [ "$byte_value" -le 90 ]; } || \
       { [ "$byte_value" -ge 97 ] && [ "$byte_value" -le 122 ]; } || \
       [ "$byte_value" -eq 45 ] || [ "$byte_value" -eq 46 ] || \
       [ "$byte_value" -eq 47 ] || [ "$byte_value" -eq 95 ] || \
       [ "$byte_value" -eq 126 ]; then
      encoded_path="${encoded_path}$(printf "\\$(printf '%03o' "$byte_value")")"
    else
      encoded_path="${encoded_path}$(printf '%%%02X' "$byte_value")"
    fi
  done
  printf '%s' "$encoded_path"
}

local_stat() {
  # "<mtime> <size> <inode>" for $1, or nothing when missing. The inode
  # rides along in-memory only (change-detection tuples); persisted
  # state lines keep the mtime+size fields.
  stat -f '%m %z %i' "$1" 2>/dev/null || true
}

http_date_to_epoch() {
  LC_ALL=C date -j -f "%a, %d %b %Y %H:%M:%S GMT" "$1" +%s 2>/dev/null || true
}

remote_mtime_of() {
  # $1 is the root's DAV base (/dav or /davf/<id>), $2 the URL-encoded
  # relative path. Prints epoch seconds or nothing.
  dav_xml="$(bridge_propfind "${url}$1/$2" || true)"
  dav_date="$(printf '%s' "$dav_xml" | sed -n 's/.*<D:getlastmodified>\([^<]*\)<\/D:getlastmodified>.*/\1/p' | head -1)"
  http_date_to_epoch "$dav_date"
}

sync_state_field() {
  # $1 = state line, $2 = tab field number (field 1 is the b64 rel path).
  printf '%s' "$1" | cut -f"$2"
}

sync_append_state() {
  # $1 newstate path, $2 rel_b64, $3 local stat tuple
  # ("<mtime> <size> <inode>"), $4 remote mtime, $5 remote size.
  # The caller threads its decision-time stat (or, for uploads, the
  # post-PUT compare stat) through $3: this function never re-stats
  # the file, so the persisted fields describe exactly the bytes the
  # caller's comparison was about.
  sync_lmtime="${3%% *}"
  sync_lrest="${3#* }"
  sync_lsize="${sync_lrest%% *}"
  printf '%s\t%s\t%s\t%s\t%s\n' "$2" "$sync_lmtime" "$sync_lsize" "$4" "$5" \
    >> "$1" || true
}

sync_upload_and_append() {
  # $1 newstate path, $2 rel_b64, $3 local path, $4 dav base,
  # $5 encoded rel, $6 previous state line (may be empty).
  # Shared by both sync passes so uploads record identical state fields:
  # after a stable PUT the post-PUT compare stat supplies the local
  # fields (never the pre-upload manifest size), and when the post-PUT
  # PROPFIND mtime is unavailable the previous state line is preserved
  # verbatim instead of synthesizing a fresh one. Edit-during-transfer:
  # the local file is statted BEFORE each PUT and re-statted after it;
  # on a mismatch the PUT is retried (bounded, 3 tries) until a PUT
  # lands with stable pre/post stats, and sync_uploaded is bumped only
  # for that stable PUT — never for an intervening unstable one whose
  # bytes a mid-edit file may not match.
  sync_upload_tries=0
  sync_upload_stable=0
  sync_post_stat=""
  while [ "$sync_upload_tries" -lt 3 ]; do
    sync_upload_tries=$((sync_upload_tries + 1))
    sync_pre_stat="$(stat -f '%m %z %i' "$3" 2>/dev/null || true)"
    if ! bridge_upload_file "${url}$4/$5" "$3"; then
      bump_counter sync_errors
      if [ -n "$6" ]; then
        printf '%s\n' "$6" >> "$1" || true
      fi
      return 1
    fi
    sync_post_stat="$(stat -f '%m %z %i' "$3" 2>/dev/null || true)"
    if [ -z "$sync_post_stat" ]; then
      # Vanished after a successful PUT: delete the just-uploaded
      # remote copy instead of preserving state (preserving would let
      # the next pass resurrect the deleted file as a download).
      # No state line is appended and no stable PUT is counted.
      if bridge_delete "${url}$4/$5"; then
        bump_counter sync_deleted
      else
        bump_counter sync_errors
      fi
      return 0
    fi
    if [ "$sync_post_stat" = "$sync_pre_stat" ]; then
      sync_upload_stable=1
      break
    fi
    # Changed between the pre/post stats: loop and re-PUT the current
    # bytes. The unstable PUT above is never counted as uploaded.
  done
  if [ "$sync_upload_stable" -ne 1 ]; then
    # Never stabilized within the retry budget: preserve the previous
    # state line so the next pass re-evaluates both sides from the last
    # confirmed state instead of trusting synthesized fields. (The
    # bridge may hold an intermediate unstable PUT; the preserved line
    # makes that read as a remote change next pass — see the
    # missing-mtime sharp edge below for the consequence.)
    if [ -n "$6" ]; then
      printf '%s\n' "$6" >> "$1" || true
    fi
    return 0
  fi
  bump_counter sync_uploaded
  sync_post_rest="${sync_post_stat#* }"
  sync_post_size="${sync_post_rest%% *}"
  case "$sync_post_size" in
    ''|*[!0-9]*) sync_post_size=0 ;;
  esac
  sync_new_rmtime="$(remote_mtime_of "$4" "$5")"
  if [ -z "$sync_new_rmtime" ]; then
    # Sharp edge, accepted — the one remaining preservation path that
    # can clobber/resurrect: the preserved state line carries stale
    # remote fields, so the next pass reads our own upload as a remote
    # change and re-downloads it (resurrecting the just-uploaded bytes
    # over any local edit made after this PUT); that post-PUT local
    # edit likewise reads as both-changed and loses to the host
    # (counted as a conflict) — the preserved line can therefore
    # DELETE a newer local edit by overwriting it with the download.
    # Rewriting the line here without a remote mtime would invent
    # state the bridge never confirmed, so the edge remains here only.
    if [ -n "$6" ]; then
      printf '%s\n' "$6" >> "$1" || true
    fi
    return 0
  fi
  sync_append_state "$1" "$2" "$sync_post_stat" "$sync_new_rmtime" "$sync_post_size"
  return 0
}

sync_one_root() {
  # $1 = root id, $2 = the root's sync directory (never a mount point).
  sync_id="$1"
  sync_local="$2"
  mkdir -p "$sync_local" || return 0
  sync_manifest="${state_dir}/sync-${sync_id}.manifest"
  sync_state="${state_dir}/sync-${sync_id}.state"
  sync_newstate="${state_dir}/sync-${sync_id}.state.tmp"
  sync_tmp="${state_dir}/sync-download-${sync_id}.tmp"
  dav_base="$(root_dav_path "$sync_id")"
  bridge_download "${url}/dav-manifest/${sync_id}" "$sync_manifest" || return 0
  printf '' > "$sync_newstate" || return 0
  tab="$(printf '\t')"
  # Pass 1: every remote entry decides download/upload/delete/skip.
  while IFS="$(printf '\t')" read -r rel_b64 remote_size remote_mtime || [ -n "$rel_b64" ]; do
    [ -n "$rel_b64" ] || continue
    rel="$(printf '%s' "$rel_b64" | base64 -d 2>/dev/null || \
      printf '%s' "$rel_b64" | base64 -D 2>/dev/null)"
    state_line="$(grep "^${rel_b64}${tab}" "$sync_state" 2>/dev/null | head -1 || true)"
    if [ -z "$rel" ]; then
      bump_counter sync_errors
      continue
    fi
    # Manifest rels must stay inside the sync dir: reject absolute paths,
    # backslashes, control characters and "." / ".." components.
    case "$rel" in
      /*|*\\*|..|../*|*/..|*/../*)
        bump_counter sync_errors
        if [ -n "$state_line" ]; then
          printf '%s\n' "$state_line" >> "$sync_newstate" || true
        fi
        continue
        ;;
    esac
    rel_ctrl="$(printf '%s' "$rel" | tr -d '\040-\176\200-\377' 2>/dev/null || true)"
    if [ -n "$rel_ctrl" ]; then
      bump_counter sync_errors
      if [ -n "$state_line" ]; then
        printf '%s\n' "$state_line" >> "$sync_newstate" || true
      fi
      continue
    fi
    local_path="${sync_local}/${rel}"
    if [ -d "$local_path" ]; then
      # Never mv a download into an existing directory; keep the state.
      bump_counter sync_errors
      if [ -n "$state_line" ]; then
        printf '%s\n' "$state_line" >> "$sync_newstate" || true
      fi
      continue
    fi
    enc_rel="$(url_encode_path "$rel")"
    local_stats="$(local_stat "$local_path")"
    remote_changed=1
    local_changed=1
    if [ -n "$state_line" ]; then
      st_lmtime="$(sync_state_field "$state_line" 2)"
      st_lsize="$(sync_state_field "$state_line" 3)"
      st_rmtime="$(sync_state_field "$state_line" 4)"
      st_rsize="$(sync_state_field "$state_line" 5)"
      remote_changed=0
      if [ "$remote_mtime" != "$st_rmtime" ] || [ "$remote_size" != "$st_rsize" ]; then
        remote_changed=1
      fi
      local_rest="${local_stats#* }"
      if [ -n "$local_stats" ] \
          && [ "${local_stats%% *}" = "$st_lmtime" ] \
          && [ "${local_rest%% *}" = "$st_lsize" ]; then
        local_changed=0
      fi
    fi
    action="skip"
    sync_conflict=0
    if [ -z "$local_stats" ]; then
      if [ -n "$state_line" ] && [ "$remote_changed" -eq 0 ]; then
        action="delete_remote"
      else
        action="download"
      fi
    elif [ "$remote_changed" -eq 1 ] && [ "$local_changed" -eq 1 ]; then
      # Counted only when the overwriting download actually lands (see
      # the download branch): a failed download preserves the state
      # line and would otherwise re-bump every pass.
      if [ -n "$state_line" ]; then
        sync_conflict=1
      fi
      action="download"
    elif [ "$remote_changed" -eq 1 ]; then
      action="download"
    elif [ "$local_changed" -eq 1 ]; then
      action="upload"
    fi
    case "$action" in
      download)
        mkdir -p "$(dirname "$local_path")" || true
        # Edit-during-transfer: local_stats was recorded at decision
        # time above. Re-stat the destination before moving the
        # download into place; a change during the download discards
        # the temp file (no move, no conflict count) and preserves the
        # previous state line so the next pass re-evaluates.
        if bridge_download_long "${url}${dav_base}/${enc_rel}" "$sync_tmp"; then
          sync_dest_stat="$(local_stat "$local_path")"
          if [ "$sync_dest_stat" != "$local_stats" ]; then
            rm -f "$sync_tmp" 2>/dev/null || true
            if [ -n "$state_line" ]; then
              printf '%s\n' "$state_line" >> "$sync_newstate" || true
            fi
          elif mv "$sync_tmp" "$local_path" 2>/dev/null; then
            bump_counter sync_downloaded
            if [ "$sync_conflict" -eq 1 ]; then
              bump_counter sync_conflicts
            fi
            # Thread the post-move stat tuple through (the pre-download
            # decision stat describes the replaced/missing destination,
            # not the downloaded bytes now in place).
            sync_append_state "$sync_newstate" "$rel_b64" "$(local_stat "$local_path")" "$remote_mtime" "$remote_size"
          else
            bump_counter sync_errors
            rm -f "$sync_tmp" 2>/dev/null || true
            if [ -n "$state_line" ]; then
              printf '%s\n' "$state_line" >> "$sync_newstate" || true
            fi
          fi
        else
          bump_counter sync_errors
          rm -f "$sync_tmp" 2>/dev/null || true
          if [ -n "$state_line" ]; then
            printf '%s\n' "$state_line" >> "$sync_newstate" || true
          fi
        fi
        ;;
      upload)
        sync_upload_and_append "$sync_newstate" "$rel_b64" "$local_path" "$dav_base" "$enc_rel" "$state_line"
        ;;
      delete_remote)
        if bridge_delete "${url}${dav_base}/${enc_rel}"; then
          bump_counter sync_uploaded
          bump_counter sync_deleted
        else
          bump_counter sync_errors
          printf '%s\n' "$state_line" >> "$sync_newstate" || true
        fi
        ;;
      *)
        # Skip: thread the decision-time stat tuple through unchanged.
        sync_append_state "$sync_newstate" "$rel_b64" "$local_stats" "$remote_mtime" "$remote_size"
        ;;
    esac
  done < "$sync_manifest"
  # Pass 2: local-only files (new here, or deleted remotely upstream).
  find "$sync_local" -type f 2>/dev/null | while IFS= read -r local_path || [ -n "$local_path" ]; do
    rel="${local_path#"${sync_local}/"}"
    case "$rel" in
      *.part) continue ;;
    esac
    rel_b64="$(printf '%s' "$rel" | base64 | tr -d '\n')"
    if grep -q "^${rel_b64}${tab}" "$sync_manifest" 2>/dev/null; then
      continue
    fi
    state_line="$(grep "^${rel_b64}${tab}" "$sync_state" 2>/dev/null | head -1 || true)"
    if [ -n "$state_line" ]; then
      st_lmtime2="$(sync_state_field "$state_line" 2)"
      st_lsize2="$(sync_state_field "$state_line" 3)"
      local_stats2="$(local_stat "$local_path")"
      local_rest2="${local_stats2#* }"
      if [ "${local_stats2%% *}" = "$st_lmtime2" ] \
          && [ "${local_rest2%% *}" = "$st_lsize2" ]; then
        rm -f "$local_path" || true
        bump_counter sync_deleted
        continue
      fi
    fi
    enc_rel="$(url_encode_path "$rel")"
    sync_upload_and_append "$sync_newstate" "$rel_b64" "$local_path" "$dav_base" "$enc_rel" "$state_line"
  done
  mv "$sync_newstate" "$sync_state" 2>/dev/null || true
  return 0
}

sync_root_if_fallback() {
  # $1 = root id. A live-mounted root needs no sync pass; a root whose
  # layout migration failed is skipped this tick.
  ensure_root_layout "$1" || return 0
  if [ "$(root_mode "$1")" = "webdav" ]; then
    return 0
  fi
  sync_one_root "$1" "$(root_sync_path "$1")" || true
}

sync_share_roots() {
  # Named roots come only from the fetched state file (never through the
  # canonical link, which may be a wedged mount). A failed fetch skips
  # named roots this tick; the default share still syncs.
  sync_root_if_fallback share || true
  if fetch_folders_file; then
    folder_line=""
    while IFS= read -r folder_line || [ -n "$folder_line" ]; do
      if ! valid_root_id "$folder_line" || [ "$folder_line" = "share" ]; then
        continue
      fi
      sync_root_if_fallback "$folder_line" || true
    done < "$folders_fetched_file"
  fi
}

# --- Staged paste snapshot, restore and queued typing ------------------------

# Types text the host queued via /input/type (base64 lines from the drain
# endpoint, so newlines and unicode survive the trip).
#
# Primary path is a staged paste, not keystrokes: snapshot the user's
# pasteboard to files, stage the text with stealth markers (transient/
# autogenerated/concealed types clipboard managers are told to ignore),
# signal the host to press Cmd+V over QMP, hold briefly so the frontmost
# app can read the staged data, then restore the snapshot if nobody
# copied meanwhile (changeCount guard). This needs no Accessibility
# grant — the pasteboard has no TCC gate and the keystroke arrives as
# real HID from QEMU. The signal is sent by the shell (one curl), not
# from inside osascript: under `use framework`, several message sends
# collide with AppleScript command names (do shell script, count,
# launch, error:) and fail to parse, which the snapshot files sidestep.
# If the host never confirms (old bridge), the legacy System Events
# keystroke is the fallback; either way failures are counted in
# input_failed instead of looking typed.

# Records the outcome tag of the latest queued-typing attempt in the
# input_last_error global (reported in the network report, where a
# bare input_failed count cannot say WHY typing fails). Tags: ok,
# stage-failed, stage-timeout, restore-failed, persist-failed,
# signal-failed, signal-timeout, keystroke-failed, decode-failed.
# Sanitized to [a-z0-9-] only (no spaces ever reach the report) and
# persisted best-effort so the tag survives agent restarts. Callers
# must run in the main shell: a setter call inside a command
# substitution would lose the global to the subshell (the file write
# would still land, and report_network falls back to it).
set_input_last_error() {
  input_last_error="$(printf '%s' "$1" | tr -dc 'a-z0-9-')"
  [ -n "$input_last_error" ] || input_last_error="none"
  printf '%s' "$input_last_error" > "$input_last_error_file" 2>/dev/null || true
}

stage_paste_snapshot() {
  # $1 = snap dir. Prints line 1 = staged changeCount, line 2 = hold
  # seconds, remaining lines = manifest (item TAB type TAB file).
  # Bounded (a hung pasteboard owner must not stall the relay) via
  # run_osascript_bounded: stdout lands in a file this wrapper prints,
  # stderr is replayed on failure, rc is preserved.
  stage_out_file="${state_dir}/paste-stage.out"
  run_osascript_bounded 10 "$stage_out_file" "${stage_out_file}.err" "$input_type_tmp_file" "$1" <<'APPLESCRIPT'
use framework "AppKit"
on run argv
    set textPath to item 1 of argv
    set snapDir to item 2 of argv
    set pb to current application's NSPasteboard's generalPasteboard()
    -- Snapshot every item/type as detached data files. Promised flavours
    -- are bound to a live owner process and cannot be captured from a
    -- one-shot script; skipping them is the accepted fidelity loss.
    set manifest to ""
    set capturedTotal to 0
    set itemIndex to 0
    set ccStart to pb's changeCount()
    set rawItems to pb's pasteboardItems()
    if rawItems is not missing value then
        repeat with anItem in rawItems
            set typeIndex to 0
            repeat with aType in (anItem's types())
                set typeName to aType as text
                if typeName starts with "com.apple.pasteboard.promised-" then
                    -- skip promised flavour
                else if typeName is not "NSPromiseContentsPboardType" then
                    set theData to anItem's dataForType:(aType)
                    if theData is not missing value then
                        set fileName to "snap-" & itemIndex & "-" & typeIndex & ".bin"
                        set writeOk to theData's writeToFile:(snapDir & "/" & fileName) atomically:(true)
                        if writeOk is false then error "cannot write snapshot data"
                        set manifest to manifest & itemIndex & tab & typeName & tab & fileName & linefeed
                        set typeIndex to typeIndex + 1
                        set capturedTotal to capturedTotal + 1
                    end if
                end if
            end repeat
            set itemIndex to itemIndex + 1
        end repeat
    end if
    if (pb's changeCount()) is not equal to ccStart then
        error "pasteboard changed during snapshot"
    end if
    -- A pasteboard whose every flavour is promised/uncapturable would
    -- be destroyed by staging+restore (empty manifest restores empty).
    -- Refuse before clearing anything; the caller falls back.
    if itemIndex > 0 and capturedTotal is 0 then
        error "pasteboard has no capturable flavours"
    end if
    -- Persist the type manifest inside the snap dir BEFORE clearing:
    -- the type names exist only in this script's memory, so a kill or
    -- timeout after clearContents would otherwise leave snapshot files
    -- the shell cannot restore from (it needs manifest.txt for types).
    -- Written atomically (atomic:true) so a torn write never reads as a
    -- complete manifest; a failed write aborts before anything clears.
    set manifestText to (current application's NSString's alloc)'s initWithString:(manifest as text)
    set manifestData to manifestText's dataUsingEncoding:(current application's NSUTF8StringEncoding)
    set manifestWriteOk to manifestData's writeToFile:(snapDir & "/manifest.txt") atomically:(true)
    if manifestWriteOk is false then error "cannot write snapshot manifest"
    set fileData to (current application's NSData's dataWithContentsOfFile:(textPath))
    set theText to (current application's NSString's alloc)'s initWithData:fileData encoding:(current application's NSUTF8StringEncoding)
    if theText is missing value then error "cannot read staged text"
    -- Stage by writing the string straight to the pasteboard, not via
    -- an NSPasteboardItem + writeObjects: that path silently produced
    -- a pasteboard no receiving app would read (the item's setString
    -- and the writeObjects result went unchecked), while a manual
    -- Cmd+V of ordinary clipboard content worked. setString:forType:
    -- on the pasteboard itself returns BOOL and adds the type to the
    -- contents, so after clearContents it creates the sole item.
    pb's clearContents()
    set stagedSetOk to pb's setString:(theText) forType:(current application's NSPasteboardTypeString)
    if stagedSetOk is false then error "cannot set staged string"
    -- Read-back verification: what a reader at Cmd+V gets must be
    -- exactly theText. Failing here aborts BEFORE the staged-cc write
    -- below, so no staged-cc exists and the caller retains the
    -- snapshot (manifest.txt is already persisted) for a later
    -- restore instead of signalling a paste holding nothing readable.
    set readBack to pb's stringForType:(current application's NSPasteboardTypeString)
    if readBack is missing value then error "staged string readback mismatch"
    if (readBack as text) is not equal to (theText as text) then error "staged string readback mismatch"
    -- Stealth markers AFTER the read-back, best-effort: each
    -- setString:forType: adds its type to the same item (types
    -- accumulate until the next clearContents), so they belong after
    -- the strict check above -- a marker failure must not fail a
    -- stage whose string already verified, and markers written first
    -- could mask a broken main write. Clipboard managers told to
    -- ignore transient/autogenerated/concealed content skip these.
    try
        pb's setString:("") forType:("org.nspasteboard.TransientType")
    end try
    try
        pb's setString:("") forType:("org.nspasteboard.AutoGeneratedType")
    end try
    try
        pb's setString:("") forType:("org.nspasteboard.ConcealedType")
    end try
    -- A marker write is not expected to disturb the string type, but
    -- the readable string is the whole point of staging: if it is
    -- gone or changed, write it again and re-verify before anything
    -- signals a paste.
    set finalReadBack to pb's stringForType:(current application's NSPasteboardTypeString)
    set guardTry to 0
    repeat while guardTry < 2
        set finalOk to false
        if finalReadBack is not missing value then
            if (finalReadBack as text) is equal to (theText as text) then
                set finalOk to true
            end if
        end if
        if finalOk then
            set guardTry to 2
        else
            set stagedResetOk to pb's setString:(theText) forType:(current application's NSPasteboardTypeString)
            if stagedResetOk is false then error "cannot set staged string"
            set finalReadBack to pb's stringForType:(current application's NSPasteboardTypeString)
            set guardTry to guardTry + 1
        end if
    end repeat
    set finalOk to false
    if finalReadBack is not missing value then
        if (finalReadBack as text) is equal to (theText as text) then
            set finalOk to true
        end if
    end if
    if finalOk is false then error "staged string readback mismatch"
    set stagedCc to pb's changeCount()
    -- Persist the staged changeCount atomically into the snap dir
    -- ITSELF, immediately after the staged string write and before the hold
    -- computation or the return value: if the process is killed or
    -- times out from here on, the shell finds this cc file and retains
    -- the snapshot dir for next-inject restore instead of deleting the
    -- only copy of the user's previous clipboard.
    set stagedCcText to (current application's NSString's alloc)'s initWithString:(stagedCc as text)
    set stagedCcData to stagedCcText's dataUsingEncoding:(current application's NSUTF8StringEncoding)
    set stagedCcWriteOk to stagedCcData's writeToFile:(snapDir & "/staged-cc") atomically:(true)
    if stagedCcWriteOk is false then error "cannot write staged changeCount"
    -- Terminals and busy apps read the pasteboard later than idle text
    -- fields; hold longer there. Frontmost lookup is best-effort only.
    set holdSecs to 1.0
    try
        set frontApp to (current application's NSWorkspace's sharedWorkspace())'s frontmostApplication()
        if frontApp is not missing value then
            set bundleId to frontApp's bundleIdentifier() as text
            if bundleId is in {"com.apple.Terminal", "com.googlecode.iterm2", "com.mitchellh.ghostty", "org.alacritty", "net.kovidgoyal.kitty", "io.wezfurlong.wezterm", "dev.warp.Warp-Stable", "com.github.wez.wezterm"} then
                set holdSecs to 1.2
            end if
        end if
    end try
    return (stagedCc as text) & linefeed & (holdSecs as text) & linefeed & manifest
end run
APPLESCRIPT
  stage_rc=$?
  if [ "$stage_rc" -ne 0 ]; then
    cat "${stage_out_file}.err" >&2 2>/dev/null || true
  fi
  cat "$stage_out_file" 2>/dev/null || true
  return "$stage_rc"
}

restore_paste_snapshot() {
  # $1 = staged changeCount ("" = unconditional restore, only for the
  # retained-snapshot failure path in inject_text_paste), $2 = snap dir,
  # $3 = manifest path. Restores only when the pasteboard still holds
  # exactly what was staged, unless $1 is empty.
  run_osascript_bounded 10 "$osa_out_file" "$osa_err_file" "$1" "$2" "$3" <<'APPLESCRIPT'
use framework "AppKit"
on run argv
    set stagedCcText to item 1 of argv
    set snapDir to item 2 of argv
    set manifestPath to item 3 of argv
    set pb to current application's NSPasteboard's generalPasteboard()
    -- Empty stagedCcText means unconditional restore: the cc was never
    -- persisted, but the snapshot files and manifest are the only copy
    -- of the user's previous clipboard, so preserving that data wins
    -- over possibly clobbering a copy made meanwhile (failure-only
    -- path; see inject_text_paste).
    if stagedCcText is not "" then
        if (pb's changeCount()) is not equal to (stagedCcText as integer) then
            return "kept-user-copy"
        end if
    end if
    set manifestText to ""
    set manifestData to (current application's NSData's dataWithContentsOfFile:(manifestPath))
    if manifestData is not missing value then
        set manifestText to ((current application's NSString's alloc)'s initWithData:manifestData encoding:(current application's NSUTF8StringEncoding)) as text
    end if
    set arr to current application's NSMutableArray's array()
    set savedCount to 0
    set currentItem to missing value
    set currentIndex to -1
    if manifestText is not "" then
        set oldDelimiters to AppleScript's text item delimiters
        repeat with manifestLine in (paragraphs of manifestText)
            if manifestLine is not "" then
                set AppleScript's text item delimiters to tab
                set parts to text items of manifestLine
                set AppleScript's text item delimiters to oldDelimiters
                if (count of parts) is 3 then
                    set itemIndex to (item 1 of parts) as integer
                    set typeName to item 2 of parts
                    set fileName to item 3 of parts
                    if itemIndex is not equal to currentIndex then
                        set currentItem to current application's NSPasteboardItem's alloc()'s init()
                        arr's addObject:(currentItem)
                        set savedCount to savedCount + 1
                        set currentIndex to itemIndex
                    end if
                    set theData to (current application's NSData's dataWithContentsOfFile:(snapDir & "/" & fileName))
                    if theData is not missing value then
                        currentItem's setData:(theData) forType:(typeName)
                    end if
                end if
            end if
        end repeat
    end if
    pb's clearContents()
    if savedCount > 0 then
        set writeOk to pb's writeObjects:(arr)
        if writeOk is false then error "restore write failed"
    end if
    return "restored"
end run
APPLESCRIPT
}

quarantine_wedged_paste_snap() {
  # Renames the retained paste snapshot aside so a snapshot whose
  # restore keeps failing stops wedging every later inject forever.
  # The dir (the only copy of the user's previous clipboard in that
  # case) is PRESERVED as paste-snap.wedged.<unix-ts> next to the snap
  # dir for manual recovery/diagnosis -- never deleted here -- and
  # only the latest 3 wedged dirs are kept (older ones are removed).
  # Returns nonzero only when the rename itself fails; pruning is
  # best-effort. The input_wedged counter is bumped on success.
  paste_wedged_ts="$(date +%s 2>/dev/null || true)"
  case "$paste_wedged_ts" in
    ''|*[!0-9]*) paste_wedged_ts="unknown" ;;
  esac
  paste_wedged_dir="${state_dir}/paste-snap.wedged.${paste_wedged_ts}"
  paste_wedged_try=0
  while [ -e "$paste_wedged_dir" ]; do
    paste_wedged_try=$((paste_wedged_try + 1))
    paste_wedged_dir="${state_dir}/paste-snap.wedged.${paste_wedged_ts}-${paste_wedged_try}"
  done
  mv "$paste_snap_dir" "$paste_wedged_dir" 2>/dev/null || return 1
  bump_counter input_wedged
  # Prune to the latest 3 wedged dirs. find+sort (no glob, no word
  # splitting: state paths may contain spaces), sorted NUMERICALLY by
  # the timestamp suffix (lexical order would misorder different
  # widths; a non-numeric suffix keys as 0, i.e. oldest). The listing
  # rides a temp file outside the wedged glob namespace; each line is
  # "<ts> <path>" and only the first field is stripped again below.
  paste_wedged_list_file="${state_dir}/paste-snap.wedged-prune.txt"
  find "$state_dir" -maxdepth 1 -type d -name 'paste-snap.wedged.*' 2>/dev/null \
    | awk '{ p=$0; n=split(p, parts, "/"); base=parts[n]
        sub(/^paste-snap\.wedged\./, "", base); ts=base
        sub(/[^0-9].*$/, "", ts); if (ts == "") ts=0
        print ts " " p }' \
    | LC_ALL=C sort -n > "$paste_wedged_list_file" 2>/dev/null || true
  paste_wedged_total="$(wc -l < "$paste_wedged_list_file" 2>/dev/null || true)"
  paste_wedged_total="$(printf '%s' "$paste_wedged_total" | tr -dc '0-9')"
  case "$paste_wedged_total" in
    ''|*[!0-9]*) paste_wedged_total=0 ;;
  esac
  paste_wedged_seen=0
  while IFS= read -r paste_wedged_line || [ -n "$paste_wedged_line" ]; do
    [ -n "$paste_wedged_line" ] || continue
    paste_wedged_seen=$((paste_wedged_seen + 1))
    if [ "$paste_wedged_seen" -le $((paste_wedged_total - 3)) ]; then
      paste_wedged_old="${paste_wedged_line#* }"
      rm -rf "$paste_wedged_old" 2>/dev/null || true
    fi
  done < "$paste_wedged_list_file"
  rm -f "$paste_wedged_list_file" 2>/dev/null || true
  return 0
}

inject_text_paste() {
  # $1 = paste sequence (monotonic, so bridge confirmations cannot be
  # confused with an earlier paste). Nonzero exit = not confirmed.
  # Retention is keyed on PRE-CLEAR markers only: the AS-written
  # manifest.txt (written before the pasteboard clears) or the AS
  # staged-cc (written atomically right after staging). Snapshot bins
  # alone mean a stage that failed BEFORE the clear — the pasteboard
  # was never touched — so such a dir (including already-wedged ones
  # whose every inject used to abort on them) is removed below and
  # this inject PROCEEDS instead of aborting forever. The shell cc
  # file ("manifest") is written only after a successful stage, when
  # both pre-clear markers already exist, so it never retains alone.
  # A retained snapshot is restored BEFORE any removal; the dir goes
  # away only after the restore succeeds or reports the staged
  # clipboard was superseded by a user copy. Wedge quarantine
  # semantics (chosen): a restore that errors in THIS call -- after
  # the existing restore attempt below, which is the conditional one
  # (the AS compares the persisted staged-cc against the current
  # changeCount; no valid cc anywhere means the legacy unconditional
  # restore) -- quarantines the dir aside in the SAME call
  # (paste-snap.wedged.<ts>, input_wedged bumped, retained state
  # reset) and this inject proceeds with a fresh stage, instead of
  # aborting forever on a wedged snapshot. Quarantine therefore never
  # happens without a restore attempt first, and exactly one failed
  # restore in this call is enough. Only when the rename itself
  # fails does the old abort-this-inject behaviour apply. The wedged
  # dir keeps the previous clipboard files for manual recovery; the
  # pasteboard may still hold the staged text until the fresh stage
  # overwrites it. The no-cc
  # case (manifest.txt present, no valid cc anywhere) restores
  # unconditionally: the snap files are then the only copy of the
  # previous clipboard, so data preservation wins over the clobber
  # risk to a copy made meanwhile (failure-only path).
  paste_retained=0
  paste_restore_failed=0
  if [ -f "${paste_snap_dir}/manifest.txt" ] \
      || [ -f "${paste_snap_dir}/staged-cc" ]; then
    paste_retained=1
  fi
  if [ "$paste_retained" -eq 1 ]; then
    # Persisted cc: prefer a valid shell "manifest" value, but an
    # invalid one falls back to the AS staged-cc value instead of
    # aborting (the old abort wedged every later inject forever).
    persisted_cc=""
    persisted_cc_seen=0
    if [ -f "${paste_snap_dir}/manifest" ]; then
      paste_cc_candidate="$(cat "${paste_snap_dir}/manifest" 2>/dev/null || true)"
      case "$paste_cc_candidate" in
        ''|*[!0-9]*)
          : # Invalid shell cc: fall through to staged-cc.
          ;;
        *)
          persisted_cc="$paste_cc_candidate"
          persisted_cc_seen=1
          ;;
      esac
    fi
    if [ "$persisted_cc_seen" -eq 0 ] && [ -f "${paste_snap_dir}/staged-cc" ]; then
      paste_cc_candidate="$(cat "${paste_snap_dir}/staged-cc" 2>/dev/null || true)"
      case "$paste_cc_candidate" in
        ''|*[!0-9]*)
          : # Invalid AS cc: leave unseen (unconditional restore).
          ;;
        *)
          persisted_cc="$paste_cc_candidate"
          persisted_cc_seen=1
          ;;
      esac
    fi
    if [ -f "${paste_snap_dir}/manifest.txt" ]; then
      # The restore above the quarantine: conditional on the persisted
      # staged-cc matching the current changeCount inside the AS (or
      # unconditional when no valid cc was persisted). Only its
      # failure in this call triggers the wedge quarantine below.
      paste_retained_restore_ok=0
      if restore_paste_snapshot "$persisted_cc" "$paste_snap_dir" "${paste_snap_dir}/manifest.txt"; then
        persisted_restore_out="$(cat "$osa_out_file" 2>/dev/null || true)"
        case "$persisted_restore_out" in
          restored|kept-user-copy)
            paste_retained_restore_ok=1
            ;;
        esac
      fi
      if [ "$paste_retained_restore_ok" -eq 1 ]; then
        rm -rf "$paste_snap_dir" 2>/dev/null || true
      else
        bump_counter input_failed
        set_input_last_error restore-failed
        if quarantine_wedged_paste_snap; then
          paste_retained=0
        else
          return 1
        fi
      fi
    else
      # staged-cc without manifest.txt: the AS script writes
      # manifest.txt BEFORE clearing/staging, so this dir is anomalous
      # (external deletion) and its bins are unrestorable without type
      # names. Remove it and proceed rather than wedging every later
      # inject on a snapshot that can never be restored.
      bump_counter input_failed
      set_input_last_error restore-failed
      rm -rf "$paste_snap_dir" 2>/dev/null || true
    fi
  fi
  rm -rf "$paste_snap_dir" 2>/dev/null || true
  if ! mkdir -p "$paste_snap_dir"; then
    set_input_last_error persist-failed
    return 1
  fi
  stage_out="$(stage_paste_snapshot "$paste_snap_dir")"
  stage_rc=$?
  if [ "$stage_rc" -ne 0 ]; then
    # run_osascript_bounded returns 124 exactly on its bounded-runner
    # timeout (see run_bounded); any other rc is a plain stage failure.
    # Set here in the parent shell: stage_paste_snapshot itself ran in
    # a command substitution, so a tag set inside it would be lost.
    if [ "$stage_rc" -eq 124 ]; then
      set_input_last_error stage-timeout
    else
      set_input_last_error stage-failed
    fi
    # Stage failed. Retention is keyed on PRE-CLEAR markers: once
    # manifest.txt exists the stage got past snapshot capture, and
    # once staged-cc exists the pasteboard was cleared and staged —
    # in both cases snap-only reasoning no longer applies. Snapshot
    # bins WITHOUT either marker mean the failure happened before the
    # clear (the pasteboard is untouched), so the dir is removed
    # safely instead of wedging the next inject.
    if [ -f "${paste_snap_dir}/staged-cc" ]; then
      # Stage landed but timed out/errored afterwards: attempt an
      # immediate conditional restore with the persisted AS cc before
      # returning (mirrors the persist-failure path below). Retain
      # the dir only if that restore fails, reports a superseding
      # user copy, or cannot run (no manifest.txt / no valid cc).
      paste_stage_cc="$(cat "${paste_snap_dir}/staged-cc" 2>/dev/null || true)"
      case "$paste_stage_cc" in
        ''|*[!0-9]*) return 1 ;;
      esac
      if [ ! -f "${paste_snap_dir}/manifest.txt" ]; then
        return 1
      fi
      if restore_paste_snapshot "$paste_stage_cc" "$paste_snap_dir" "${paste_snap_dir}/manifest.txt"; then
        stage_restore_out="$(cat "$osa_out_file" 2>/dev/null || true)"
        if [ "$stage_restore_out" = "restored" ]; then
          rm -rf "$paste_snap_dir" 2>/dev/null || true
        fi
        # kept-user-copy or anything else: retain for the next inject.
      fi
      return 1
    fi
    if [ -f "${paste_snap_dir}/manifest.txt" ]; then
      # Past snapshot capture, before staged-cc: retain for the next
      # inject's unconditional restore (see the retention block).
      return 1
    fi
    rm -rf "$paste_snap_dir" 2>/dev/null || true
    return 1
  fi
  staged_cc="$(printf '%s' "$stage_out" | head -1)"
  hold_secs="$(printf '%s' "$stage_out" | sed -n '2p')"
  case "$staged_cc" in
    ''|*[!0-9]*)
      staged_cc="$(cat "${paste_snap_dir}/staged-cc" 2>/dev/null || true)"
      ;;
  esac
  # manifest.txt is the AS script's atomic write (before the clear):
  # the shell must NOT rewrite it (a shell printf|tail rewrite would
  # defeat that atomicity and could expose a torn manifest). Verify
  # its existence after the successful stage instead. The shell cc
  # persist ("manifest" file) is written via temp+mv inside the snap
  # dir so a torn write never reads as a complete cc. Both checks run
  # BEFORE the signal: on any failure, restore immediately this cycle
  # from the in-memory cc (AS manifest intact), count the failure, and
  # do not signal at all (never signal with a manifest.txt failure).
  paste_persist_failed=0
  if [ ! -f "${paste_snap_dir}/manifest.txt" ]; then
    paste_persist_failed=1
  fi
  case "$staged_cc" in
    ''|*[!0-9]*)
      bump_counter input_failed
      set_input_last_error persist-failed
      if [ -f "${paste_snap_dir}/staged-cc" ] \
          || [ -f "${paste_snap_dir}/manifest.txt" ]; then
        return 1
      fi
      rm -rf "$paste_snap_dir" 2>/dev/null || true
      return 1
      ;;
  esac
  paste_manifest_tmp="$(mktemp "${paste_snap_dir}/manifest.tmp.XXXXXX" 2>/dev/null || true)"
  if [ -z "$paste_manifest_tmp" ]; then
    paste_persist_failed=1
  elif ! printf '%s' "$staged_cc" > "$paste_manifest_tmp"; then
    paste_persist_failed=1
    rm -f "$paste_manifest_tmp" 2>/dev/null || true
  elif ! mv "$paste_manifest_tmp" "${paste_snap_dir}/manifest"; then
    paste_persist_failed=1
    rm -f "$paste_manifest_tmp" 2>/dev/null || true
  fi
  if [ "$paste_persist_failed" -eq 1 ]; then
    bump_counter input_failed
    set_input_last_error persist-failed
    # Immediate restore needs the AS manifest; without it the snapshot
    # is unrestorable and the dir is retained for the next inject's
    # anomaly handling instead of clearing the pasteboard blindly.
    if [ -f "${paste_snap_dir}/manifest.txt" ] \
        && restore_paste_snapshot "$staged_cc" "$paste_snap_dir" "${paste_snap_dir}/manifest.txt"; then
      persist_restore_out="$(cat "$osa_out_file" 2>/dev/null || true)"
      case "$persist_restore_out" in
        restored|kept-user-copy)
          rm -rf "$paste_snap_dir" 2>/dev/null || true
          ;;
        *) : # Keep the dir for next-inject retention via staged-cc. ;;
      esac
    fi
    return 1
  fi
  case "$hold_secs" in
    ''|*[!0-9.]*) hold_secs="1.0" ;;
  esac
  printf '' > "$paste_signal_status_file" 2>/dev/null || true
  printf '%s' "$1" | bridge_post_paste_signal "${url}/input/paste"
  signal_rc=$?
  if [ "$signal_rc" -eq 0 ]; then
    sleep "$hold_secs" 2>/dev/null || sleep 1
  else
    # 504 = the bridge held the request and the host never confirmed
    # the paste; curl rc 28 = our own client timeout. Both mean the
    # paste chord timing question, distinct from any other failure.
    paste_signal_status="$(cat "$paste_signal_status_file" 2>/dev/null || true)"
    if [ "$paste_signal_status" = "504" ] || [ "$signal_rc" -eq 28 ]; then
      set_input_last_error signal-timeout
    else
      set_input_last_error signal-failed
    fi
  fi
  if restore_paste_snapshot "$staged_cc" "$paste_snap_dir" "${paste_snap_dir}/manifest.txt"; then
    restore_out="$(cat "$osa_out_file" 2>/dev/null || true)"
    case "$restore_out" in
      restored|kept-user-copy)
        # Snapshot files are a full copy of the user's previous
        # clipboard: never leave them after a successful paste cycle.
        rm -rf "$paste_snap_dir" 2>/dev/null || true
        ;;
      *)
        bump_counter input_failed
        set_input_last_error restore-failed
        paste_restore_failed=1
        ;;
    esac
  else
    # Restore failed: count it and keep the snapshot dir on disk (with
    # the persisted staged changeCount) so the previous clipboard is
    # not destroyed by the failed restore; the next inject retries the
    # restore before removing anything (and quarantines it aside if
    # that restore fails again -- see the retention block).
    bump_counter input_failed
    set_input_last_error restore-failed
    paste_restore_failed=1
  fi
  # Return status is the signal's, as before: a failed post-paste
  # restore must not make type_queued_input retry with the keystroke
  # fallback (the text already landed). "ok" is recorded only when
  # the signal confirmed AND the restore afterwards did not fail.
  if [ "$signal_rc" -eq 0 ]; then
    if [ "$paste_restore_failed" -eq 0 ]; then
      set_input_last_error ok
    fi
    return 0
  fi
  return 1
}

type_queued_input() {
  bridge_download_fast "${url}/input/drain" "$input_drain_tmp_file" || return 0
  [ -s "$input_drain_tmp_file" ] || return 0
  encoded_line=""
  while IFS= read -r encoded_line || [ -n "$encoded_line" ]; do
    [ -n "$encoded_line" ] || continue
    { printf '%s' "$encoded_line" | base64 -d 2>/dev/null || \
      printf '%s' "$encoded_line" | base64 -D 2>/dev/null; } \
      > "$input_type_tmp_file" 2>/dev/null || true
    if [ ! -s "$input_type_tmp_file" ]; then
      bump_counter input_failed
      set_input_last_error decode-failed
      continue
    fi
    paste_seq=$(( $(read_number_file "$paste_seq_file" 0) + 1 ))
    printf '%s' "$paste_seq" > "$paste_seq_file" 2>/dev/null || true
    if inject_text_paste "$paste_seq"; then
      bump_counter input_typed
      continue
    fi
    # Fallback: legacy keystroke. No try wrapper on purpose — a denied
    # keystroke (missing Accessibility) must surface as a nonzero exit so
    # input_failed counts it instead of looking typed.
    run_osascript_bounded 10 "$osa_out_file" "$osa_err_file" "$input_type_tmp_file" <<'APPLESCRIPT'
use framework "AppKit"
on run argv
    set fileData to (current application's NSData's dataWithContentsOfFile:(item 1 of argv))
    if fileData is missing value then return "fail"
    set typeText to ((current application's NSString's alloc)'s initWithData:fileData encoding:(current application's NSUTF8StringEncoding)) as text
    if typeText is missing value then return "fail"
    if typeText is "" then return "fail"
    tell application "System Events" to keystroke typeText
    return "ok"
end run
APPLESCRIPT
    keystroke_rc=$?
    keystroke_out="$(cat "$osa_out_file" 2>/dev/null || true)"
    if [ "$keystroke_rc" -eq 0 ] && [ "$keystroke_out" = "ok" ]; then
      bump_counter input_typed
      set_input_last_error ok
    else
      bump_counter input_failed
      set_input_last_error keystroke-failed
    fi
  done < "$input_drain_tmp_file"
  return 0
}

# --- Frontmost report and wingeom lifecycle ----------------------------------

# Reports the frontmost app (bundle, name, pid) to the bridge. The full
# window geometry comes from the optional wingeom helper (same endpoint);
# this identity-only report is the fallback when the helper binary is
# absent, and it is skipped while the helper runs so the two never
# overwrite each other with different shapes.
report_frontmost() {
  if wingeom_alive; then
    return 0
  fi
  # Bundle, name and pid come back on separate lines (no delimiter to
  # split on); each field is JSON-escaped shell-side.
  run_osascript_bounded 5 "$frontmost_tmp_file" "$osa_err_file" <<'APPLESCRIPT'
use framework "AppKit"
set ws to current application's NSWorkspace's sharedWorkspace()
set frontApp to ws's frontmostApplication()
if frontApp is missing value then
    return ""
end if
set bid to frontApp's bundleIdentifier()
if bid is missing value then set bid to ""
set nm to frontApp's localizedName()
if nm is missing value then set nm to ""
return (bid as text) & linefeed & (nm as text) & linefeed & ((frontApp's processIdentifier()) as text)
APPLESCRIPT
  front_rc=$?
  if [ "$front_rc" -ne 0 ]; then
    return 0
  fi
  front_bundle=""
  front_name=""
  front_pid=""
  { IFS= read -r front_bundle || true; IFS= read -r front_name || true; \
    IFS= read -r front_pid || true; } < "$frontmost_tmp_file"
  if [ -z "$front_bundle" ] && [ -z "$front_name" ] && [ -z "$front_pid" ]; then
    return 0
  fi
  case "$front_pid" in
    ''|*[!0-9]*) front_pid=0 ;;
  esac
  front_bundle_json="$(json_escape "$front_bundle")"
  front_name_json="$(json_escape "$front_name")"
  printf '{"bundle":"%s","name":"%s","pid":%s}' "$front_bundle_json" "$front_name_json" "$front_pid" \
    | bridge_post_stdin_fast "${url}/active-window" || true
}

maybe_start_wingeom() {
  # The compiled helper (when the install step managed to build it) streams
  # one JSON window-list line per tick on stdout; forward them to the
  # bridge, throttled to at most one POST per second (intermediate lines
  # are dropped/coalesced) and detached so a bridge outage never blocks
  # the pipe reader. Started once; the recorded helper pid plus an exact
  # ps command match and the recorded reader pid (wingeom_alive) keep
  # restarts from stacking copies. The helper is spawned directly by
  # this main shell (its parent is this shell) and the reader subshell
  # is its sibling, not its parent or child. The helper gets this
  # agent's pid in REIMS_AGENT_PID and exits when the agent is gone;
  # its life is also bounded by SIGPIPE/EPIPE on stdout writes when the
  # sibling reader exits, and the reader's life is bounded by EOF on
  # the FIFO when the helper exits. The reader pidfile is written
  # synchronously by this starter from $! right after spawning the
  # reader subshell (no interior self-pid write), so wingeom_alive
  # never probes a stale pidfile from a previous generation.
  # The FIFO is per-generation (unique suffix per spawn: agent pid,
  # self pid and a counter in the 077 state dir) so a dying previous
  # reader can never remove or reuse the current generation's FIFO.
  # The reader subshell therefore never removes its FIFO; this starter
  # cleans stale generation FIFOs (and the legacy fixed path) at spawn,
  # and the signal trap kills the live helper/reader jobs. The sole
  # caller is the serial main loop, so there is no two-starter race.
  # A recycled wingeom pid is guarded shell-side by the exact ps
  # command match in wingeom_alive; the helper's own agent-pid check
  # accepts that a reused agent pid reads alive, mitigated there by the
  # getppid()==1 orphan check and SIGPIPE/EPIPE when the reader exits.
  [ -x "$wingeom_bin" ] || return 0
  if wingeom_alive; then
    return 0
  fi
  self_pid
  wingeom_gen_counter=$((wingeom_gen_counter + 1))
  rm -f "$wingeom_fifo" "$wingeom_pid_file" "$wingeom_reader_pid_file" 2>/dev/null || true
  rm -f "${state_dir}"/wingeom.fifo-* 2>/dev/null || true
  wingeom_gen_fifo="${state_dir}/wingeom.fifo-$$-$self_pid_value-$wingeom_gen_counter"
  mkfifo "$wingeom_gen_fifo" 2>/dev/null || return 0
  REIMS_AGENT_PID="$$" "$wingeom_bin" 2>/dev/null > "$wingeom_gen_fifo" &
  wingeom_pid=$!
  printf '%s' "$wingeom_pid" > "$wingeom_pid_file" 2>/dev/null || true
  (
    wg_last_forward=0
    while IFS= read -r wingeom_line || [ -n "$wingeom_line" ]; do
      case "$wingeom_line" in
        '{'*)
          wg_now="$(date +%s)"
          if [ $((wg_now - wg_last_forward)) -lt 1 ]; then
            continue
          fi
          wg_last_forward="$wg_now"
          printf '%s' "$wingeom_line" | bridge_post_stdin_fast "${url}/active-window" >/dev/null 2>&1 &
          ;;
      esac
    done < "$wingeom_gen_fifo"
    # Deliberately no FIFO removal here: the starter cleans stale
    # generation FIFOs at the next spawn (see above).
  ) >/dev/null 2>&1 &
  wingeom_reader_pid=$!
  printf '%s' "$wingeom_reader_pid" > "$wingeom_reader_pid_file" 2>/dev/null || true
}

# --- Overlayd state channel and lifecycle ------------------------------------

# Channel agent -> overlayd: this section publishes one JSON snapshot
# (overlay-state.json, schema v1 below) atomically (temp + mv in the
# 077 state dir) on every tick, heartbeat included, so the resident
# helper never has to guess whether the agent is alive. The helper
# polls the file every 250 ms and renders the last events, the cached
# clipboard policy and the outcome counters. A torn write is
# impossible by construction: readers only ever see the complete old
# or complete new file. Channel helper -> agent: overlay-action.txt
# holds one action token ("cancel" during a transfer); the agent
# consumes it in transfer_wait_bg while a transfer runs
# (overlay_take_cancel) or once per tick otherwise
# (overlay_consume_action). Open-share and dismiss are helper-local
# and never reach the agent. During a transfer the snapshot also
# carries the "transfer" object (current file, byte progress, totals)
# refreshed by the polling loop in transfer_wait_bg.
#
# Schema v1 (single line, names escaped via json_escape):
#   {"v":1,"ts":<epoch>,"agent_pid":<pid>,"lp_status":"<http code>",
#    "clip_enabled":0|1,"clip_direction":"...","clip_text":0|1,
#    "clip_files":0|1,"clip_images":0|1,"share_mounted":0|1,
#    "last_error":"<tag>","counters":{"guest_files_uploaded":N,
#    "guest_files_failed":N,"typed_files_applied":N,
#    "typed_files_failed":N,"typed_image_applied":N,
#    "typed_image_failed":N},"transfer":<transfer|null>,
#    "events":[<event>, ...]}
# transfer (null when idle) is the in-flight download/upload:
#   {"dir":"h2g"|"g2h","kind":"...","name":"...","index":N,
#    "count":N,"bytes":N,"total":N}
# Each event is one overlay-events.jsonl line:
#   {"ts":N,"dir":"h2g"|"g2h","kind":"text"|"files"|"image",
#    "name":"...","bytes":N,"result":"ok"|"failed","error":"<tag>",
#    "stage":"started"|"progress"|"done"}
# The state snapshot embeds the last five events; the ring file keeps
# the last thirty lines (see overlay_note_event). Additive fields
# (transfer, stage) stay within v1: older helpers ignore them.
#
# overlay.conf (same state dir) is the helper's user configuration:
# the agent creates it with defaults on first start (see
# overlay_ensure_conf below and the install script in vm.rs) and
# never overwrites an existing file; the helper re-reads it whenever
# its mtime changes, so edits need no helper restart.

# Creates overlay.conf with the helper defaults when (and only
# when) it does not exist yet, so a user's edited file survives
# every agent reinstall and every tick. The publish is a hardlink
# of a fully written temp file: ln fails instead of overwriting
# when the destination appeared in the meantime, so the existing
# config always wins the race. Best effort (always returns 0): the
# helper falls back to the same defaults when the file is missing,
# and a later call retries. Called at the top of maybe_start_overlay
# (first loop tick, then every 15 ticks), which also recreates a
# deleted file with defaults within one cadence.
overlay_ensure_conf() {
  [ -f "$overlay_conf_file" ] && return 0
  oec_tmp_file="${overlay_conf_file}.tmp-$$"
  {
    printf '%s\n' \
      '# Reims overlay panel configuration. overlayd re-reads this' \
      '# file automatically when it changes; invalid values fall' \
      '# back to the defaults shown here.' \
      '# position: top-right | top-left | bottom-right | bottom-left' \
      'position=top-right' \
      '# Seconds after a finished transfer before the panel hides' \
      '# itself; 0 = never autohide.' \
      'autohide_secs=6' \
      '# 1 = clicks pass through the panel background; the action' \
      '# buttons (Open ReimsShare/Cancel/Hide) stay clickable.' \
      'clickthrough=0' \
      '# 1 = show the panel when overlayd starts; 0 = start hidden' \
      '# and only appear on transfers or new clipboard events.' \
      'show_on_start=1'
  } > "$oec_tmp_file" 2>/dev/null || {
    rm -f "$oec_tmp_file" 2>/dev/null || true
    return 0
  }
  ln "$oec_tmp_file" "$overlay_conf_file" 2>/dev/null || true
  rm -f "$oec_tmp_file" 2>/dev/null || true
  return 0
}

# True when the recorded overlayd helper pid is alive AND is really
# the helper binary (a recycled pid running something else does not
# count). Mirrors wingeom_alive minus the FIFO reader: overlayd has
# no stdout consumer, it only polls the state file.
overlay_alive() {
  overlay_pid="$(cat "$overlay_pid_file" 2>/dev/null || true)"
  case "$overlay_pid" in
    ''|*[!0-9]*) return 1 ;;
  esac
  kill -0 "$overlay_pid" 2>/dev/null || return 1
  overlay_cmd="$(ps -ww -p "$overlay_pid" -o command= 2>/dev/null || true)"
  [ "$overlay_cmd" = "$overlay_bin" ]
}

# Prints the summed outcome counter named $1 (legacy numeric file plus
# every per-source file), the same sum report_network reports.
overlay_counter_sum() {
  oc_sum_name="$1"
  oc_sum_value="$(read_number_file "${state_dir}/${oc_sum_name}.count" 0)"
  for oc_part_file in "${state_dir}/${oc_sum_name}.count."*; do
    [ -e "$oc_part_file" ] || continue
    [ -f "$oc_part_file" ] || continue
    oc_part_value="$(read_number_file "$oc_part_file" 0)"
    oc_sum_value=$((oc_sum_value + oc_part_value))
  done
  printf '%s' "$oc_sum_value"
}

# Records the in-flight transfer the overlay panel renders in its
# "Transfer now" section (published via overlay_write_state):
# $1 = dir (h2g|g2h), $2 = kind, $3 = current file name, $4 = file
# index (1-based), $5 = file count, $6 = bytes done in the current
# file (downloads: .part stat; uploads: 0, sent bytes are not
# observable), $7 = current file total (0 when unknown).
overlay_transfer_set() {
  overlay_transfer_active=1
  overlay_transfer_dir="$1"
  overlay_transfer_kind="$2"
  overlay_transfer_name="$3"
  overlay_transfer_index="$4"
  overlay_transfer_count="$5"
  overlay_transfer_bytes="$6"
  overlay_transfer_total="$7"
  case "$overlay_transfer_index" in
    ''|*[!0-9]*) overlay_transfer_index=0 ;;
  esac
  case "$overlay_transfer_count" in
    ''|*[!0-9]*) overlay_transfer_count=0 ;;
  esac
  case "$overlay_transfer_bytes" in
    ''|*[!0-9]*) overlay_transfer_bytes=0 ;;
  esac
  case "$overlay_transfer_total" in
    ''|*[!0-9]*) overlay_transfer_total=0 ;;
  esac
}

overlay_transfer_clear() {
  overlay_transfer_active=0
  overlay_transfer_dir=""
  overlay_transfer_kind=""
  overlay_transfer_name=""
  overlay_transfer_index=0
  overlay_transfer_count=0
  overlay_transfer_bytes=0
  overlay_transfer_total=0
}

# True (and consumes the action file) when the overlay helper asked to
# cancel the in-flight transfer. Polled by transfer_wait_bg while a
# download/upload runs; a stray token outside a transfer is discarded
# by overlay_consume_action at tick end as before.
overlay_take_cancel() {
  [ -f "$overlay_action_file" ] || return 1
  oc_token="$(cat "$overlay_action_file" 2>/dev/null || true)"
  rm -f "$overlay_action_file" 2>/dev/null || true
  [ "$oc_token" = "cancel" ]
}

# Waits for the background curl in $bridge_bg_pid (see
# bridge_download_bg / bridge_post_file_bg), publishing overlay state
# every ~250ms: $1 = progress file to stat for byte progress (""
# for uploads, whose sent bytes are unobservable — the panel shows
# an indeterminate bar). Returns 0 when curl succeeded, 2 when the
# user cancelled via the overlay (curl killed and reaped), otherwise
# curl's own exit code. transfer_poll_bytes carries the last stat.
transfer_poll_bytes=0
transfer_wait_bg() {
  tw_file="$1"
  transfer_poll_bytes=0
  while kill -0 "$bridge_bg_pid" 2>/dev/null; do
    if [ -n "$tw_file" ]; then
      tw_size="$(stat -f %z "$tw_file" 2>/dev/null || true)"
      case "$tw_size" in
        ''|*[!0-9]*) tw_size=0 ;;
      esac
      transfer_poll_bytes="$tw_size"
      overlay_transfer_bytes="$tw_size"
    fi
    overlay_write_state || true
    if overlay_take_cancel; then
      kill "$bridge_bg_pid" 2>/dev/null || true
      wait "$bridge_bg_pid" 2>/dev/null || true
      return 2
    fi
    sleep 0.25
  done
  wait "$bridge_bg_pid" 2>/dev/null
  tw_rc=$?
  if [ -n "$tw_file" ]; then
    tw_size="$(stat -f %z "$tw_file" 2>/dev/null || true)"
    case "$tw_size" in
      ''|*[!0-9]*) tw_size=0 ;;
    esac
    transfer_poll_bytes="$tw_size"
    overlay_transfer_bytes="$tw_size"
  fi
  return "$tw_rc"
}

# Appends one clipboard event to the ring file (best effort, always
# returns 0: visibility must never break the relay). $1 = direction
# (h2g|g2h), $2 = kind (text|files|image), $3 = display name (may be
# empty for text), $4 = byte count (0 when unknown), $5 = result
# (ok|failed), $6 = short error tag ("" when ok), $7 = stage
# (started|progress|done; omitted means done, the pre-stage shape).
# started/progress events mark transfer phases (one per batch start /
# per completed file); done is the terminal outcome. The stage field
# is additive within schema v1: older helpers ignore it.
overlay_note_event() {
  oe_dir="$1"
  oe_kind="$2"
  oe_name="$3"
  oe_bytes="$4"
  oe_result="$5"
  oe_error="$6"
  oe_stage="${7:-done}"
  case "$oe_stage" in
    started|progress|done) ;;
    *) oe_stage="done" ;;
  esac
  case "$oe_dir" in
    h2g|g2h) ;;
    *) return 0 ;;
  esac
  case "$oe_kind" in
    text|files|image) ;;
    *) return 0 ;;
  esac
  case "$oe_result" in
    ok) ;;
    *) oe_result="failed" ;;
  esac
  case "$oe_bytes" in
    ''|*[!0-9]*) oe_bytes=0 ;;
  esac
  oe_ts="$(date +%s 2>/dev/null || true)"
  case "$oe_ts" in
    ''|*[!0-9]*) oe_ts=0 ;;
  esac
  oe_name_json="$(json_escape "$oe_name")"
  oe_error_json="$(json_escape "$oe_error")"
  printf '{"ts":%s,"dir":"%s","kind":"%s","name":"%s","bytes":%s,"result":"%s","error":"%s","stage":"%s"}\n' \
    "$oe_ts" "$oe_dir" "$oe_kind" "$oe_name_json" "$oe_bytes" "$oe_result" "$oe_error_json" "$oe_stage" \
    >> "$overlay_events_file" 2>/dev/null || true
  # Ring bound: keep only the last thirty lines, rewritten through a
  # temp outside the events namespace and renamed over the ring.
  oe_trim_tmp="${overlay_events_file}.tmp-$$"
  if tail -n 30 "$overlay_events_file" > "$oe_trim_tmp" 2>/dev/null; then
    if ! mv "$oe_trim_tmp" "$overlay_events_file" 2>/dev/null; then
      rm -f "$oe_trim_tmp" 2>/dev/null || true
    fi
  fi
  return 0
}

# Publishes the overlay state snapshot (schema above) atomically.
# Called once per tick from the main loop, after all clipboard work,
# so the heartbeat, policy, counters and events are this tick's. Best
# effort: a failed write leaves the previous snapshot for the helper
# to age out, never a torn file.
overlay_write_state() {
  ow_ts="$(date +%s 2>/dev/null || true)"
  case "$ow_ts" in
    ''|*[!0-9]*) ow_ts=0 ;;
  esac
  ow_lp_status_json=""
  case "$lp_status" in
    ''|*[!0-9]*) ;;
    *) ow_lp_status_json="$lp_status" ;;
  esac
  ow_enabled=0
  [ "$clip_enabled" = "1" ] && ow_enabled=1
  ow_text=0
  [ "$clip_sync_text" = "1" ] && ow_text=1
  ow_files=0
  [ "$clip_sync_files" = "1" ] && ow_files=1
  ow_images=0
  [ "$clip_sync_images" = "1" ] && ow_images=1
  ow_direction_json="$(json_escape "$clip_direction")"
  ow_last_error_json="$(json_escape "$overlay_last_error")"
  ow_share_mounted=0
  if is_mounted "${state_dir}/mount-node"; then
    ow_share_mounted=1
  fi
  ow_guest_uploaded="$(overlay_counter_sum guest_files_uploaded)"
  ow_guest_failed="$(overlay_counter_sum guest_files_failed)"
  ow_typed_files_applied="$(overlay_counter_sum typed_files_applied)"
  ow_typed_files_failed="$(overlay_counter_sum typed_files_failed)"
  ow_typed_image_applied="$(overlay_counter_sum typed_image_applied)"
  ow_typed_image_failed="$(overlay_counter_sum typed_image_failed)"
  # Embed the last five ring lines verbatim (each is a complete JSON
  # object built by overlay_note_event). The tail goes through a temp
  # file so a file name containing spaces survives line by line.
  ow_events_json=""
  ow_tail_file="${state_dir}/overlay-events.tail-$$"
  if [ -f "$overlay_events_file" ]; then
    if tail -n 5 "$overlay_events_file" > "$ow_tail_file" 2>/dev/null; then
      while IFS= read -r ow_event_line || [ -n "$ow_event_line" ]; do
        [ -n "$ow_event_line" ] || continue
        if [ -n "$ow_events_json" ]; then
          ow_events_json="${ow_events_json},"
        fi
        ow_events_json="${ow_events_json}${ow_event_line}"
      done < "$ow_tail_file"
    fi
    rm -f "$ow_tail_file" 2>/dev/null || true
  fi
  ow_transfer_json="null"
  if [ "$overlay_transfer_active" = "1" ]; then
    ow_tr_dir_json="$(json_escape "$overlay_transfer_dir")"
    ow_tr_kind_json="$(json_escape "$overlay_transfer_kind")"
    ow_tr_name_json="$(json_escape "$overlay_transfer_name")"
    ow_transfer_json="$(printf '{"dir":"%s","kind":"%s","name":"%s","index":%s,"count":%s,"bytes":%s,"total":%s}' \
      "$ow_tr_dir_json" "$ow_tr_kind_json" "$ow_tr_name_json" \
      "$overlay_transfer_index" "$overlay_transfer_count" \
      "$overlay_transfer_bytes" "$overlay_transfer_total")"
  fi
  ow_state_tmp="${overlay_state_file}.tmp-$$"
  if ! printf '{"v":1,"ts":%s,"agent_pid":%s,"lp_status":"%s","clip_enabled":%s,"clip_direction":"%s","clip_text":%s,"clip_files":%s,"clip_images":%s,"share_mounted":%s,"last_error":"%s","counters":{"guest_files_uploaded":%s,"guest_files_failed":%s,"typed_files_applied":%s,"typed_files_failed":%s,"typed_image_applied":%s,"typed_image_failed":%s},"transfer":%s,"events":[%s]}\n' \
      "$ow_ts" "$$" "$ow_lp_status_json" "$ow_enabled" "$ow_direction_json" \
      "$ow_text" "$ow_files" "$ow_images" "$ow_share_mounted" "$ow_last_error_json" \
      "$ow_guest_uploaded" "$ow_guest_failed" "$ow_typed_files_applied" \
      "$ow_typed_files_failed" "$ow_typed_image_applied" "$ow_typed_image_failed" \
      "$ow_transfer_json" "$ow_events_json" > "$ow_state_tmp" 2>/dev/null; then
    rm -f "$ow_state_tmp" 2>/dev/null || true
    return 0
  fi
  if ! mv "$ow_state_tmp" "$overlay_state_file" 2>/dev/null; then
    rm -f "$ow_state_tmp" 2>/dev/null || true
  fi
  return 0
}

# Consumes one helper action token per tick. The file is removed as
# soon as it is read, so a stale token can never fire later. A "cancel"
# token arriving DURING a transfer is consumed by transfer_wait_bg
# (overlay_take_cancel) and interrupts it; one arriving while idle is
# discarded here. open-share/dismiss are handled inside the helper.
overlay_consume_action() {
  [ -f "$overlay_action_file" ] || return 0
  ow_action_token="$(cat "$overlay_action_file" 2>/dev/null || true)"
  rm -f "$overlay_action_file" 2>/dev/null || true
  case "$ow_action_token" in
    cancel|dismiss|open_share) : ;;
    *) : ;;
  esac
  return 0
}

# Starts the resident overlayd helper once (lifecycle mirror of
# maybe_start_wingeom, minus the FIFO reader: overlayd needs no
# stdout consumer). The helper gets this agent's pid in
# REIMS_AGENT_PID and exits when the agent is gone; the signal trap
# kills it as a background job. The pidfile is written synchronously
# by this starter from $! right after spawning, so overlay_alive
# never probes a stale pidfile from a previous generation. The sole
# caller is the serial main loop, so there is no two-starter race.
# A recycled helper pid is guarded shell-side by the exact ps
# command match in overlay_alive; the helper's own agent-pid check
# accepts that a reused agent pid reads alive, mitigated there by
# the getppid()==1 orphan check (see overlayd.swift).
maybe_start_overlay() {
  overlay_ensure_conf || true
  [ -x "$overlay_bin" ] || return 0
  if overlay_alive; then
    return 0
  fi
  REIMS_AGENT_PID="$$" "$overlay_bin" >/dev/null 2>/dev/null &
  overlay_pid=$!
  printf '%s' "$overlay_pid" > "$overlay_pid_file" 2>/dev/null || true
}

# --- Main loop: the 1s tick and its ordering contract ------------------------

trap cleanup_on_signal INT TERM

# Seed with the current clipboard so loading the agent does not immediately
# upload it to the host (SH-16).
last="$(pbpaste_safe)"
seen_text="$last"
mount_ticks=0
sync_ticks=0
front_ticks=0

while true; do
  # Foreground longpoll first: it paces the loop (the bridge waits up
  # to 1s when nothing changed) in place of the old fixed sleep, and it
  # refreshes the cached clipboard policy + meta snapshot the blocks
  # below consume. since=0 on the first pass answers a set slot's
  # current payload at once; the never-set slot (id 0) waits out the
  # 1s like any unchanged id (S8c — it must not spin the loop). The
  # host_last_id dedup in apply_typed_from_host keeps that first
  # answer from re-applying anything.
  clipboard_block_ok=1
  bridge_longpoll_meta "${url}/clipboard/meta?since=${lp_since}&wait=1" 1
  lp_rc=$?
  case "$lp_status" in
    200|304) ;;
    *) clipboard_block_ok=0 ;;
  esac
  if [ "$lp_rc" -ne 0 ]; then
    clipboard_block_ok=0
  fi
  if [ "$lp_status" = "503" ]; then
    clip_enabled=0
  fi

  # Mount maintenance runs on a slow cadence (probes can take seconds);
  # failures are silent on purpose: clipboard relay keeps working.
  # Mount/frontmost cadences run even when the longpoll failed: only
  # the host-to-guest apply blocks below are skipped on an error/503
  # tick; guest-to-host detection/upload runs every tick (see below).
  mount_ticks=$((mount_ticks + 1))
  if [ $((mount_ticks % 15)) -eq 1 ]; then
    maybe_start_mount_tick || true
    maybe_start_wingeom || true
    maybe_start_overlay || true
    report_network || true
    prune_err_log || true
  fi
  front_ticks=$((front_ticks + 1))
  if [ $((front_ticks % 4)) -eq 0 ]; then
    report_frontmost || true
  fi

  # Guest-to-host detection and upload run on EVERY tick, whatever
  # the longpoll answered (200/304/error/503) — deliberately NOT
  # inside a clipboard_block_ok guard (S8c). That guard used to wrap
  # them, so an error/503 tick skipped guest-to-host sync entirely
  # and a fast empty-slot 200 answer raced them in a hot loop:
  # detection only reads the pasteboard, and the uploads gate
  # themselves (clip_enabled=0 after a 503; a dead bridge fails the
  # POST and leaves the markers behind for the next tick). The
  # host-to-guest applies stay gated — they need a successful
  # longpoll snapshot. Tick order is otherwise unchanged:
  # sync_guest_typed first, then the legacy host text apply, then
  # the legacy guest text upload, then apply_typed_from_host — the
  # user's copy is captured before any host payload can overwrite
  # the pasteboard, and local_clip is resampled after the host text
  # apply so host text is never uploaded straight back.
  remote=""
  local_clip="$(pbpaste_safe)"

  # Typed detection+sync runs BEFORE the legacy text block below so
  # clip_has_files is this tick's flag, not last tick's: a multi-file
  # pasteboard's path list must not slip into the text upload path on
  # the first tick it appears. No legacy->typed dependency breaks in
  # this order (the typed sync keys only on its hash/id files and the
  # pasteboard itself, never on last/seen_text), and the legacy block's
  # single-file guard below remains as a belt. This sync only reads
  # the pasteboard, so the local_clip sampled above stays valid.
  sync_guest_typed || true

  # Host-to-guest legacy text apply (gated: needs the longpoll tick).
  # Separate markers: `last` (synced) advances only on a successful
  # pbcopy / POST, while `seen_text` records values already observed so
  # ineligible ones are not retried every tick. A failed transfer keeps
  # both markers behind, so the change is retried next tick instead of
  # being lost forever.
  if [ "$clipboard_block_ok" -eq 1 ]; then
    if host_apply_allowed text; then
      remote="$(bridge_curl_get_fast "${url}/clipboard" || true)"
    fi
    if [ -n "${remote}" ] && [ "${remote}" != "${last}" ] && [ "${remote}" != "${local_clip}" ]; then
      if printf '%s' "${remote}" | pbcopy_safe; then
        last="${remote}"
        seen_text="${remote}"
        overlay_note_event h2g text "" "${#remote}" ok "" done
        local_clip="$(pbpaste_safe)"
      fi
    fi
  fi

  # Legacy guest-to-host text upload: unconditional like the typed
  # sync above (every longpoll branch), policy-gated inside.
  if [ "${local_clip}" != "${last}" ] && [ "${local_clip}" != "${seen_text}" ]; then
    if [ "$clip_has_files" -eq 1 ]; then
      # File URLs on the pasteboard (per the latest detection): paths
      # must never upload as text. Leave both markers behind; the next
      # tick's detection refreshes the flag before any retry.
      :
    elif [ -n "${local_clip}" ] && [ "${#local_clip}" -le "${max_bytes}" ] \
        && [ ! -f "${local_clip}" ] && guest_upload_allowed text; then
      # An empty pbpaste usually means a non-text clipboard (files/image):
      # uploading "" would clobber the bridge text payload with nothing.
      # Likewise, pbpaste prints file paths for file clipboards — that
      # string is not clipboard text; the typed sync owns that case.
      if printf '%s' "${local_clip}" | bridge_post_stdin_fast "${url}/clipboard"; then
        last="${local_clip}"
        seen_text="${local_clip}"
        overlay_note_event g2h text "" "${#local_clip}" ok "" done
      fi
    elif [ -n "${local_clip}" ] && [ "${#local_clip}" -le "${max_bytes}" ] \
        && [ ! -f "${local_clip}" ]; then
      # Text upload is policy-forbidden this tick: leave both markers
      # behind (do NOT record seen) so re-enabling retries the upload.
      :
    else
      # Ineligible (empty, oversized, or a file path): remember it as
      # seen so it is not re-judged every tick, without marking synced.
      seen_text="${local_clip}"
    fi
  fi

  # Host-to-guest typed apply (gated like the legacy text apply):
  # consumes the longpoll snapshot refreshed/retained above.
  if [ "$clipboard_block_ok" -eq 1 ]; then
    apply_typed_from_host || true
  fi

  # /input/drain stays AFTER all clipboard work above (typed sync,
  # legacy text, snapshot apply) in this tick. Coordination point for
  # the future IME task: its drain hooks in at this exact spot — do not
  # move type_queued_input above the clipboard blocks, or queued typing
  # could race the pasteboard writes those blocks just performed.
  # The drain also runs on longpoll-error ticks (best effort: its own
  # fetch simply fails silent when the bridge is unreachable).
  type_queued_input || true
  sync_ticks=$((sync_ticks + 1))
  if [ $((sync_ticks % 5)) -eq 0 ]; then
    # Sync runs in the background under the shared lock: the child
    # generates its own token+pid and acquires the lock as its first
    # action (a contended loser fails after one mutex-acquire + sample
    # round trip); transfers must not stall the loop. counter_src="sync"
    # keeps this worker's outcome-counter bumps off the main/mount files.
    (
      counter_src="sync"
      new_lock_token
      sync_bg_token="$lock_token_value"
      self_pid
      if try_lock "$sync_lock" "$sync_bg_token" "$self_pid_value"; then
        sync_share_roots
        release_lock "$sync_lock" "$sync_bg_token"
      fi
    ) >/dev/null 2>&1 &
  fi

  # Overlayd channel, last in the tick: consume at most one helper
  # action token (a cancel during a transfer was already consumed by
  # transfer_wait_bg), then publish this tick's state snapshot for the
  # helper's 250 ms poll. The write runs on every tick, longpoll
  # outcome included, so the panel heartbeat never goes stale while
  # the agent itself is alive.
  overlay_consume_action || true
  overlay_write_state || true

  # Pacing: a healthy tick was already paced by the bridge-side
  # longpoll wait; an error/503 tick gets the fixed 2s pause instead of
  # spinning against a dead or disabled bridge.
  if [ "$clipboard_block_ok" -eq 0 ]; then
    sleep 2
  fi
done
