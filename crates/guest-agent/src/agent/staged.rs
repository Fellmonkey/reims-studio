//! The staged-paste machine and queued-input drain (phase 2c):
//! the paste-snap protocol, inject/restore/quarantine, the paste
//! signal and the keystroke fallback, split out of `agent.rs` to
//! keep both files reviewable. The `impl Agent` block here can see
//! the parent module's private state exactly like inline code.

use super::*;

/// The staged-paste hold for a frontmost bundle id (the shell stage
/// snippet's table): terminals and busy apps read the pasteboard
/// later than idle text fields, so they hold 1.2 s instead of the
/// default 1.0 s. The lookup is best-effort — no frontmost app
/// reads as the default hold.
pub(super) fn paste_hold_for_bundle(bundle_id: Option<&str>) -> Duration {
    const TERMINAL_BUNDLE_IDS: [&str; 8] = [
        "com.apple.Terminal",
        "com.googlecode.iterm2",
        "com.mitchellh.ghostty",
        "org.alacritty",
        "net.kovidgoyal.kitty",
        "io.wezfurlong.wezterm",
        "dev.warp.Warp-Stable",
        "com.github.wez.wezterm",
    ];
    if bundle_id.is_some_and(|id| TERMINAL_BUNDLE_IDS.contains(&id)) {
        Duration::from_millis(1200)
    } else {
        Duration::from_secs(1)
    }
}

/// Parses a persisted staged changeCount exactly like the shell
/// validators: non-empty and digits only, else the value is treated
/// as unseen (falling back to the next cc source, or to an
/// unconditional restore). Delegates to the canonical
/// `config::parse_digits_option` — identical on the `read_state_text`
/// inputs used here (that reader already strips the trailing CR/LF
/// run the shared parser also tolerates).
fn parse_cc_text(text: &str) -> Option<u64> {
    parse_digits_option(text)
}

/// The six-bit value of one standard-alphabet base64 byte.
fn base64_value(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes one `/input/drain` base64 line the way the shell's
/// `base64 -d` consumer does: standard alphabet, padding optional.
/// `None` for any byte outside the alphabet.
pub(super) fn base64_decode_line(line: &[u8]) -> Option<Vec<u8>> {
    let values: Vec<u32> = line
        .iter()
        .filter(|&&byte| byte != b'=')
        .map(|&byte| base64_value(byte))
        .collect::<Option<Vec<_>>>()?;
    let mut output = Vec::with_capacity(values.len() * 3 / 4);
    for chunk in values.chunks(4) {
        let mut accumulator: u32 = 0;
        for (index, value) in chunk.iter().enumerate() {
            accumulator |= value << (18 - 6 * index);
        }
        let packed = accumulator.to_be_bytes();
        output.push(packed[1]);
        if chunk.len() == 4 || chunk.len() > 2 {
            output.push(packed[2]);
        }
        if chunk.len() == 4 {
            output.push(packed[3]);
        }
    }
    Some(output)
}

/// Writes `bytes` to `dest` atomically (temp beside the destination
/// plus rename, like the shell's `mv` publishes and the AppleScript
/// `writeToFile:atomically:`): a torn write never reads as a
/// complete file. False when either step fails.
fn write_atomic(dest: &Path, bytes: &[u8]) -> bool {
    let tmp = tmp_path(dest);
    if fs::write(&tmp, bytes).is_err() {
        return false;
    }
    if fs::rename(&tmp, dest).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}

/// The keystroke-fallback AppleScript snippet (plan variant (a):
/// the thin snippet stays, CGEvent is not used), byte-identical to
/// the shell agent's queued-input fallback snippet. It compiles
/// under the `check-applescripts` workflow's osacompile gate
/// (`crates/guest-agent/src/keystroke.applescript`).
pub(super) const KEYSTROKE_SNIPPET: &str = include_str!("../keystroke.applescript");

/// The bounded-runner budget of the shell keystroke fallback
/// (`run_osascript_bounded 10`).
const KEYSTROKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs the keystroke fallback snippet through `osascript` on stdin
/// (`osascript - <text path>`, exactly the shell's argv shape) and
/// reports whether it answered `ok` — a denied keystroke (missing
/// Accessibility) must surface as failure so `input_failed` counts
/// it instead of looking typed. The run is bounded like the shell
/// `run_bounded` (10 s, then the child is killed) through the shared
/// channel-drained runner, so a descendant holding stdout open
/// after `osascript` exits cannot stall the drain past the budget.
fn run_keystroke_snippet(text_path: &Path) -> bool {
    let args = crate::osascript_stdin_argv([text_path.as_os_str()]);
    let run = run_bounded_with_stdin(
        "osascript",
        &args,
        Some(KEYSTROKE_SNIPPET.as_bytes()),
        KEYSTROKE_TIMEOUT,
    );
    run.success()
        && String::from_utf8(run.stdout)
            .is_ok_and(|output| output.trim_end_matches(['\r', '\n']) == "ok")
}

/// One successful staged-paste stage: the pasteboard changeCount
/// the staged text landed under (persisted as `staged-cc` and the
/// shell `manifest` cc) and the hold the frontmost bundle id
/// selects.
struct StagedPaste {
    change_count: i64,
    hold: Duration,
}

/// The outcome of one [`Agent::restore_paste_snapshot`]: the
/// snapshot was written back, or the pasteboard had moved on (the
/// user copied something new after staging) and was left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreOutcome {
    Restored,
    KeptUserCopy,
}

/// Sleeps one staged-paste hold (the shell `sleep "$hold_secs"` after
/// a confirmed paste signal): the injected test sleeper runs
/// synchronously (deterministic tests observe the hold without
/// waiting), otherwise the hold awaits the tokio timer so the
/// current-thread agent runtime keeps serving the bridge and pasteboard
/// work while it waits.
async fn sleep_paste_hold(sleeper: Option<&mut HoldSleeper>, hold: Duration) {
    if let Some(sleeper) = sleeper {
        sleeper(hold);
    } else {
        tokio::time::sleep(hold).await;
    }
}

impl Agent {
    /// Records a queued-typing outcome tag (the shell
    /// `set_input_last_error`): sanitized to `[a-z0-9-]`, empty reads
    /// as `none`, persisted best-effort to `input-last-error` (no
    /// trailing newline, like the shell `printf`).
    /// Journals one queued-typing outcome (host-to-guest text the
    /// agent typed itself, never a pasteboard capture): the event's
    /// method is `typing`, its destination the frontmost app at
    /// outcome time, and its name empty (text events carry no file
    /// name — the panel shows the text icon).
    fn note_typing_event(&self, bytes: u64, result: &str, error: &str) {
        let dest = self.pasteboard_dest();
        self.overlay_note_event_full(
            "h2g", "text", "", bytes, result, error, "done", &dest, "typing", "",
        );
    }

    fn set_input_last_error(&mut self, tag: &str) {
        let mut sanitized = sanitize_tag(tag);
        if sanitized.is_empty() {
            sanitized = String::from("none");
        }
        let _ = fs::write(self.state_path("input-last-error"), &sanitized);
        self.input_last_error = sanitized;
    }

    /// The retained snapshot directory (`paste-snap`).
    fn paste_snap_dir(&self) -> PathBuf {
        self.state_path("paste-snap")
    }

    /// Removes the retained snapshot directory tree (the shell
    /// `rm -rf "$paste_snap_dir" || true`): best effort, failures
    /// never break the relay.
    fn remove_paste_snap(&self) {
        let _ = fs::remove_dir_all(self.paste_snap_dir());
    }

    /// Stages one queued text (the shell `stage_paste_snapshot`):
    /// snapshot every capturable flavour to `snap-<item>-<n>.bin`
    /// files, persist `manifest.txt` atomically BEFORE the clear,
    /// write the text at pasteboard level with read-back
    /// verification and the stealth markers, persist `staged-cc`,
    /// and pick the hold from the frontmost bundle id. Any failure
    /// is a plain `Err(())` — the caller branches on the on-disk
    /// pre-clear markers (`manifest.txt` / `staged-cc`) exactly like
    /// the shell does.
    fn stage_paste_snapshot(&self, snap_dir: &Path, text: &str) -> Result<StagedPaste, ()> {
        let cc_start = self
            .pasteboard
            .probe()
            .map(|probe| probe.change_count)
            .map_err(|_| ())?;
        // Detached flavour bins first (a write failure aborts before
        // the manifest); the per-item index counts only captured
        // flavours, like the snippet's `typeIndex`. One flavour is in
        // memory at a time: each is persisted before the next arrives.
        let mut manifest = String::new();
        let mut current_item: Option<usize> = None;
        let mut captured_in_item: usize = 0;
        let mut captured_total: usize = 0;
        let mut write_failed = false;
        let item_count = self
            .pasteboard
            .visit_flavors(&mut |item_index, type_name, data| {
                if current_item != Some(item_index) {
                    current_item = Some(item_index);
                    captured_in_item = 0;
                }
                let file_name = format!("snap-{item_index}-{captured_in_item}.bin");
                captured_in_item += 1;
                if !write_atomic(&snap_dir.join(&file_name), data) {
                    write_failed = true;
                    return false;
                }
                manifest.push_str(&format!("{item_index}\t{type_name}\t{file_name}\n"));
                captured_total += 1;
                true
            })
            .map_err(|_| ())?;
        if write_failed {
            return Err(());
        }
        // A copy landing during the capture invalidates it (the
        // snippet's post-capture changeCount comparison).
        let cc_now = self
            .pasteboard
            .probe()
            .map(|probe| probe.change_count)
            .map_err(|_| ())?;
        if cc_now != cc_start {
            return Err(());
        }
        // A pasteboard whose every flavour is promised would be
        // destroyed by staging+restore (an empty manifest restores
        // empty): refuse before clearing anything.
        if item_count > 0 && captured_total == 0 {
            return Err(());
        }
        // The manifest lands BEFORE the clear, atomically: the type
        // names exist only in the backend capture, so a kill after
        // the clear must still find them on disk.
        if !write_atomic(&snap_dir.join("manifest.txt"), manifest.as_bytes()) {
            return Err(());
        }
        // Stage the text pasteboard-level (never an item +
        // writeObjects, which silently produced unreadable staged
        // content in the shell agent's history): plain write, strict
        // read-back, then the stealth markers (empty strings the
        // clipboard managers skip), then the final read-back guard
        // that re-writes the string when a marker disturbed it.
        // No `staged-cc` exists until every check passed, so a
        // failure here retains the snapshot for a later restore.
        self.pasteboard.write_text(text, false).map_err(|_| ())?;
        if self.pasteboard.text().ok().flatten().as_deref() != Some(text) {
            return Err(());
        }
        self.pasteboard.write_text(text, true).map_err(|_| ())?;
        let mut guard_resets: usize = 0;
        loop {
            if self.pasteboard.text().ok().flatten().as_deref() == Some(text) {
                break;
            }
            if guard_resets >= 2 {
                return Err(());
            }
            self.pasteboard.write_text(text, true).map_err(|_| ())?;
            guard_resets += 1;
        }
        let staged_cc = self
            .pasteboard
            .probe()
            .map(|probe| probe.change_count)
            .map_err(|_| ())?;
        // Persisted atomically right after staging: from here on a
        // kill must find the cc file and retain the snapshot dir
        // instead of deleting the only copy of the previous
        // clipboard.
        if !write_atomic(
            &snap_dir.join("staged-cc"),
            staged_cc.to_string().as_bytes(),
        ) {
            return Err(());
        }
        let hold = paste_hold_for_bundle(
            self.pasteboard
                .frontmost_bundle_id()
                .ok()
                .flatten()
                .as_deref(),
        );
        Ok(StagedPaste {
            change_count: staged_cc,
            hold,
        })
    }

    /// Restores a retained snapshot (the shell
    /// `restore_paste_snapshot`): `Some(cc)` restores only while the
    /// pasteboard still holds exactly the staged content,
    /// `None` restores unconditionally (the failure-only retained
    /// path, where the snap files are the only copy left). A
    /// manifest group whose bin files all vanished contributes no
    /// flavour here (the shell created an empty item for it).
    fn restore_paste_snapshot(
        &self,
        staged_cc: Option<u64>,
        snap_dir: &Path,
    ) -> Result<RestoreOutcome, ()> {
        if let Some(expected) = staged_cc {
            let current = self
                .pasteboard
                .probe()
                .map(|probe| probe.change_count)
                .map_err(|_| ())?;
            if u64::try_from(current).ok() != Some(expected) {
                return Ok(RestoreOutcome::KeptUserCopy);
            }
        }
        let manifest_text = fs::read_to_string(snap_dir.join("manifest.txt")).unwrap_or_default();
        // One bin at a time: each manifest line's bytes are handed to
        // the backend before the next line is read, so the restore
        // never holds the whole snapshot. The on-disk format is the
        // shell's (`item\ttype\tfile`), so snapshots written by older
        // agents restore unchanged.
        let mut lines = manifest_text.lines();
        let mut next = move || -> Option<crate::SnapshotFlavor> {
            for line in lines.by_ref() {
                if line.is_empty() {
                    continue;
                }
                let mut parts = line.split('\t');
                let (Some(item), Some(type_name), Some(file_name), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                let Ok(item_index) = item.parse::<usize>() else {
                    continue;
                };
                let Ok(data) = fs::read(snap_dir.join(file_name)) else {
                    continue;
                };
                return Some(crate::SnapshotFlavor {
                    item_index,
                    type_name: type_name.to_owned(),
                    data,
                });
            }
            None
        };
        self.pasteboard
            .restore_flavors_from(&mut next)
            .map_err(|_| ())?;
        Ok(RestoreOutcome::Restored)
    }

    /// Quarantines a wedged retained snapshot (the shell
    /// `quarantine_wedged_paste_snap`): renames `paste-snap` aside
    /// to `paste-snap.wedged.<unix-ts>` (with `-1`, `-2`, … suffixes
    /// on same-second collisions) so a snapshot whose restore keeps
    /// failing stops blocking every later inject. The wedged dir is
    /// the only copy of that previous clipboard: preserved for
    /// manual recovery, pruned to the latest 3 (numeric timestamp
    /// order, a non-numeric suffix keys as 0 = oldest). Returns
    /// false only when the rename itself fails; the `input_wedged`
    /// counter bumps on success.
    pub(super) fn quarantine_wedged_paste_snap(&self) -> bool {
        let ts = epoch_secs().to_string();
        let mut wedged_dir = self.state_path(&format!("paste-snap.wedged.{ts}"));
        let mut suffix: u64 = 0;
        while wedged_dir.exists() {
            suffix += 1;
            wedged_dir = self.state_path(&format!("paste-snap.wedged.{ts}-{suffix}"));
        }
        if fs::rename(self.paste_snap_dir(), &wedged_dir).is_err() {
            return false;
        }
        self.bump_counter("input_wedged");
        let mut wedged: Vec<(u64, PathBuf)> = Vec::new();
        if let Ok(entries) = fs::read_dir(self.config.state_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(suffix) = name.strip_prefix("paste-snap.wedged.") else {
                    continue;
                };
                if !entry.path().is_dir() {
                    continue;
                }
                let numeric: String = suffix
                    .chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect();
                let key = numeric.parse::<u64>().unwrap_or(0);
                wedged.push((key, entry.path()));
            }
        }
        wedged.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        if wedged.len() > 3 {
            for (_, path) in &wedged[..wedged.len() - 3] {
                let _ = fs::remove_dir_all(path);
            }
        }
        true
    }

    /// Injects one queued text through the staged-paste machine
    /// (the shell `inject_text_paste`, branch for branch): retained
    /// snapshot restore-or-quarantine first, fresh stage, shell cc
    /// persist, `POST /input/paste` signal, hold, conditional
    /// restore. True only when the signal confirmed — a failed
    /// post-paste restore does not un-confirm a landed paste (the
    /// caller must not retry it with the keystroke fallback).
    async fn inject_text_paste(&mut self, paste_seq: u64, text: &str) -> bool {
        let snap_dir = self.paste_snap_dir();
        let manifest_txt = snap_dir.join("manifest.txt");
        let staged_cc_path = snap_dir.join("staged-cc");
        // Retention is keyed on the pre-clear markers only.
        if manifest_txt.exists() || staged_cc_path.exists() {
            // Persisted cc: the shell `manifest` wins when valid,
            // else the AS `staged-cc`; no valid cc anywhere means the
            // unconditional restore.
            let manifest_cc_path = snap_dir.join("manifest");
            let mut persisted_cc: Option<u64> = None;
            if manifest_cc_path.exists() {
                persisted_cc = parse_cc_text(&read_state_text(&manifest_cc_path));
            }
            if persisted_cc.is_none() && staged_cc_path.exists() {
                persisted_cc = parse_cc_text(&read_state_text(&staged_cc_path));
            }
            if manifest_txt.exists() {
                match self.restore_paste_snapshot(persisted_cc, &snap_dir) {
                    Ok(_) => {
                        self.remove_paste_snap();
                    }
                    Err(()) => {
                        self.bump_counter("input_failed");
                        self.set_input_last_error("restore-failed");
                        if !self.quarantine_wedged_paste_snap() {
                            return false;
                        }
                    }
                }
            } else {
                // staged-cc without manifest.txt is unrestorable
                // (the types are gone): drop the dir and proceed
                // instead of wedging every later inject on it.
                self.bump_counter("input_failed");
                self.set_input_last_error("restore-failed");
                self.remove_paste_snap();
            }
        }
        self.remove_paste_snap();
        if fs::create_dir_all(&snap_dir).is_err() {
            self.set_input_last_error("persist-failed");
            return false;
        }
        let staged = match self.stage_paste_snapshot(&snap_dir, text) {
            Ok(staged) => staged,
            Err(()) => {
                self.set_input_last_error("stage-failed");
                if staged_cc_path.exists() {
                    // The stage landed but failed afterwards: try an
                    // immediate conditional restore from the persisted
                    // cc; retain the dir unless it restored.
                    let Some(stage_cc) = parse_cc_text(&read_state_text(&staged_cc_path)) else {
                        return false;
                    };
                    if !manifest_txt.exists() {
                        return false;
                    }
                    if matches!(
                        self.restore_paste_snapshot(Some(stage_cc), &snap_dir),
                        Ok(RestoreOutcome::Restored)
                    ) {
                        self.remove_paste_snap();
                    }
                    return false;
                }
                if manifest_txt.exists() {
                    // Past capture, before staged-cc: retain for the
                    // next inject's restore.
                    return false;
                }
                // Failed before the clear: the pasteboard is
                // untouched, the dir goes away safely.
                self.remove_paste_snap();
                return false;
            }
        };
        let Some(staged_cc) = u64::try_from(staged.change_count).ok() else {
            self.bump_counter("input_failed");
            self.set_input_last_error("persist-failed");
            if !staged_cc_path.exists() && !manifest_txt.exists() {
                self.remove_paste_snap();
            }
            return false;
        };
        // The shell cc persist (`manifest`, temp + rename inside the
        // snap dir) plus the manifest.txt existence verify run
        // BEFORE the signal: on any failure, restore immediately
        // this cycle and never signal.
        let mut persist_failed = !manifest_txt.exists();
        if !persist_failed {
            let tmp = snap_dir.join(format!("manifest.tmp-{}", std::process::id()));
            let persisted = fs::write(&tmp, staged_cc.to_string()).is_ok()
                && fs::rename(&tmp, snap_dir.join("manifest")).is_ok();
            if !persisted {
                persist_failed = true;
                let _ = fs::remove_file(&tmp);
            }
        }
        if persist_failed {
            self.bump_counter("input_failed");
            self.set_input_last_error("persist-failed");
            if manifest_txt.exists()
                && matches!(
                    self.restore_paste_snapshot(Some(staged_cc), &snap_dir),
                    Ok(RestoreOutcome::Restored | RestoreOutcome::KeptUserCopy)
                )
            {
                self.remove_paste_snap();
            }
            return false;
        }
        // The paste signal: the bridge holds the request until the
        // host presses the paste chord and confirms. The status
        // file carries the final attempt's HTTP code (000 on a
        // transport failure), like the shell's `-w` capture.
        let status_path = self.state_path("paste-signal.status");
        let _ = fs::write(&status_path, "");
        let signal_result = self.client.post_paste_signal(paste_seq).await;
        let signal_status = match &signal_result {
            Ok(()) => String::from("200"),
            Err(error) => error
                .status()
                .map_or_else(|| String::from("000"), |code| code.to_string()),
        };
        let _ = fs::write(&status_path, &signal_status);
        let signal_ok = signal_result.is_ok();
        if signal_ok {
            sleep_paste_hold(self.hold_sleeper.as_mut(), staged.hold).await;
        } else {
            // 504 = the bridge held the request and the host never
            // confirmed; a client timeout is the same question.
            let tag = match &signal_result {
                Err(ExchangeError::Status { status: 504, .. } | ExchangeError::Timeout) => {
                    "signal-timeout"
                }
                _ => "signal-failed",
            };
            self.set_input_last_error(tag);
        }
        let mut restore_failed = false;
        match self.restore_paste_snapshot(Some(staged_cc), &snap_dir) {
            Ok(_) => {
                self.remove_paste_snap();
            }
            Err(()) => {
                // Keep the snapshot dir (with the persisted staged
                // cc): the next inject retries the restore before
                // removing anything, quarantining it aside if that
                // restore fails again.
                self.bump_counter("input_failed");
                self.set_input_last_error("restore-failed");
                restore_failed = true;
            }
        }
        if signal_ok {
            if !restore_failed {
                self.set_input_last_error("ok");
            }
            return true;
        }
        false
    }

    /// Runs the keystroke fallback for one queued text: the bounded
    /// `osascript` snippet over the staged text file (or the test
    /// runner seam). Its verdict decides `input_typed` vs
    /// `input_failed` — no try wrapper on purpose, a denied
    /// keystroke must count as failed.
    ///
    /// The run happens on the blocking pool: the agent runtime is
    /// current-thread, and the bounded snippet may block for its full
    /// 10 s budget, which must not stall clipboard work, the paste
    /// wait or signal handling.
    async fn run_keystroke_fallback(&self, text_path: &Path) -> bool {
        let text_path = text_path.to_path_buf();
        let runner = self.keystroke_runner.as_ref().map(std::sync::Arc::clone);
        let joined = tokio::task::spawn_blocking(move || match runner {
            Some(runner) => {
                let mut runner = runner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                runner(&text_path)
            }
            None => run_keystroke_snippet(&text_path),
        })
        .await;
        match joined {
            Ok(verdict) => verdict,
            // The blocking task was cancelled by runtime shutdown:
            // nothing typed, same verdict as a failed run.
            Err(error) if error.is_cancelled() => false,
            // A panicking runner keeps its old semantics: the panic
            // surfaces on the agent task instead of vanishing.
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }

    /// Drains and types the queued host input (the shell
    /// `type_queued_input`, at its exact tick position after all
    /// clipboard work): one base64 line per queued text, staged
    /// inject per element, keystroke fallback when the inject did
    /// not confirm. An unreachable bridge or an empty drain is a
    /// no-op.
    pub(super) async fn type_queued_input(&mut self) {
        let Ok(body) = self.client.drain_input().await else {
            return;
        };
        let _ = fs::write(self.state_path("input-drain.txt"), &body);
        if body.is_empty() {
            return;
        }
        let text_file = self.state_path("input-type.txt");
        for raw_line in body.split(|byte| *byte == b'\n') {
            let line: &[u8] = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if line.is_empty() {
                continue;
            }
            let decoded = base64_decode_line(line).filter(|bytes| !bytes.is_empty());
            let Some(decoded) = decoded else {
                self.bump_counter("input_failed");
                self.set_input_last_error("decode-failed");
                self.note_typing_event(0, "failed", "decode-failed");
                continue;
            };
            let decoded_len = u64::try_from(decoded.len()).unwrap_or(u64::MAX);
            if fs::write(&text_file, &decoded).is_err() {
                self.bump_counter("input_failed");
                self.set_input_last_error("decode-failed");
                self.note_typing_event(decoded_len, "failed", "decode-failed");
                continue;
            }
            let Ok(text) = String::from_utf8(decoded) else {
                // Unreachable through the real bridge (its queue is
                // UTF-8 text); the shell stages it and both the
                // stage and the fallback fail on the undecodable
                // bytes instead.
                self.bump_counter("input_failed");
                self.set_input_last_error("decode-failed");
                self.note_typing_event(decoded_len, "failed", "decode-failed");
                continue;
            };
            let paste_seq =
                read_number_file(&self.state_path("paste-seq.count"), 0).saturating_add(1);
            let _ = fs::write(self.state_path("paste-seq.count"), paste_seq.to_string());
            if self.inject_text_paste(paste_seq, &text).await {
                self.bump_counter("input_typed");
                self.note_typing_event(decoded_len, "ok", "");
                continue;
            }
            if self.run_keystroke_fallback(&text_file).await {
                self.bump_counter("input_typed");
                self.set_input_last_error("ok");
                self.note_typing_event(decoded_len, "ok", "");
            } else {
                self.bump_counter("input_failed");
                self.set_input_last_error("keystroke-failed");
                self.note_typing_event(decoded_len, "failed", "keystroke-failed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::{
        FakePasteboard, PasteboardError, PasteboardSnapshot, Probe, SnapshotFlavor, TYPE_PNG,
        TYPE_STRING,
    };

    use super::*;

    /// What crossed the streaming boundary: how many flavours each way
    /// and any use of the aggregate snapshot/restore API, which is
    /// exactly the regression these tests guard. A per-flavour "peak" is
    /// deliberately not recorded: a restore backend must hold every item
    /// until its single publish (AppKit's `writeObjects:`), so the
    /// largest flavour that crossed says nothing about what is retained.
    #[derive(Debug, Clone, Default)]
    struct StreamGauge {
        visited: usize,
        restored: usize,
        aggregate_snapshots: usize,
        aggregate_restores: usize,
    }

    /// The counting wrapper around the pasteboard boundary. It stores
    /// no clipboard bytes itself: it measures each flavour as it
    /// crosses and records whether the staged machine took the
    /// memory-bounded path.
    struct CountingPasteboard {
        inner: Arc<FakePasteboard>,
        gauge: Arc<Mutex<StreamGauge>>,
    }

    impl CountingPasteboard {
        fn gauge(&self) -> std::sync::MutexGuard<'_, StreamGauge> {
            self.gauge
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }
    }

    impl Pasteboard for CountingPasteboard {
        fn backend_name(&self) -> &'static str {
            self.inner.backend_name()
        }

        fn probe(&self) -> Result<Probe, PasteboardError> {
            self.inner.probe()
        }

        fn types(&self) -> Result<Vec<String>, PasteboardError> {
            self.inner.types()
        }

        fn text(&self) -> Result<Option<String>, PasteboardError> {
            self.inner.text()
        }

        fn write_text(&self, text: &str, stealth: bool) -> Result<(), PasteboardError> {
            self.inner.write_text(text, stealth)
        }

        fn write_files(&self, paths: &[PathBuf]) -> Result<(), PasteboardError> {
            self.inner.write_files(paths)
        }

        fn image_png(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
            self.inner.image_png()
        }

        fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
            self.inner.image_tiff()
        }

        fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
            self.inner.write_image_png(png)
        }

        fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
            self.gauge().aggregate_snapshots += 1;
            self.inner.snapshot_flavors()
        }

        fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
            self.gauge().aggregate_restores += 1;
            self.inner.restore_flavors(flavors)
        }

        fn visit_flavors(
            &self,
            visit: &mut dyn FnMut(usize, &str, &[u8]) -> bool,
        ) -> Result<usize, PasteboardError> {
            let gauge = Arc::clone(&self.gauge);
            self.inner
                .visit_flavors(&mut |item_index, type_name, data| {
                    gauge
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .visited += 1;
                    visit(item_index, type_name, data)
                })
        }

        fn restore_flavors_from(
            &self,
            next: &mut dyn FnMut() -> Option<SnapshotFlavor>,
        ) -> Result<(), PasteboardError> {
            let gauge = Arc::clone(&self.gauge);
            self.inner.restore_flavors_from(&mut || {
                let flavor = next()?;
                gauge
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .restored += 1;
                Some(flavor)
            })
        }

        fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
            self.inner.frontmost_bundle_id()
        }
    }

    /// Stages and restores `items` through the counting wrapper,
    /// returning (elapsed, the aggregate path's peak for the A/B
    /// record, what crossed the stream, the pasteboard).
    fn run_staged_round_trip(
        items: Vec<Vec<(String, Vec<u8>)>>,
    ) -> (std::time::Duration, usize, StreamGauge, Arc<FakePasteboard>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_dir = dir.path().join("state");
        let snap_dir = state_dir.join("paste-snap");
        std::fs::create_dir_all(&snap_dir).expect("snap dir");
        let fake = Arc::new(FakePasteboard::new());
        fake.user_copy_flavors(items);
        // What the old aggregate path held at once: every flavour.
        let aggregate_peak: usize = fake
            .snapshot_flavors()
            .expect("aggregate snapshot")
            .flavors
            .iter()
            .map(|flavor| flavor.data.len())
            .sum();
        let gauge = Arc::new(Mutex::new(StreamGauge::default()));
        let agent = Agent::new(
            AgentConfig::new("127.0.0.1:9", "token", state_dir),
            Box::new(CountingPasteboard {
                inner: Arc::clone(&fake),
                gauge: Arc::clone(&gauge),
            }),
        );
        let started = std::time::Instant::now();
        agent
            .stage_paste_snapshot(&snap_dir, "queued text")
            .expect("stage");
        agent
            .restore_paste_snapshot(None, &snap_dir)
            .expect("restore");
        let elapsed = started.elapsed();
        let gauge = gauge
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        (elapsed, aggregate_peak, gauge, fake)
    }

    #[test]
    fn staged_snapshot_round_trips_multiflavor_through_the_streaming_api() {
        let items = vec![
            vec![
                (TYPE_STRING.to_owned(), b"user buffer text".to_vec()),
                (String::from("com.example.custom"), vec![7_u8; 4096]),
            ],
            vec![(TYPE_PNG.to_owned(), crate::SAMPLE_PNG_1X1.to_vec())],
            vec![(String::from("com.example.big"), vec![9_u8; 8192])],
        ];
        let flavour_count: usize = items.iter().map(Vec::len).sum();
        let (elapsed, aggregate_peak, gauge, fake) = run_staged_round_trip(items.clone());
        println!("staged snapshot: elapsed={elapsed:?} aggregate_peak={aggregate_peak}");
        assert_eq!(
            gauge.aggregate_snapshots, 0,
            "the stage must stream, not snapshot the whole clipboard"
        );
        assert_eq!(
            gauge.aggregate_restores, 0,
            "the restore must stream, not rebuild the whole snapshot"
        );
        assert_eq!(gauge.visited, flavour_count);
        assert_eq!(gauge.restored, flavour_count);
        // The round trip put back exactly the original clipboard,
        // item grouping included.
        let restored = fake.snapshot_flavors().expect("re-snapshot");
        let expected: Vec<SnapshotFlavor> = items
            .iter()
            .enumerate()
            .flat_map(|(item_index, item)| {
                item.iter().map(move |(type_name, data)| SnapshotFlavor {
                    item_index,
                    type_name: type_name.clone(),
                    data: data.clone(),
                })
            })
            .collect();
        assert_eq!(restored.flavors, expected);
    }

    /// A/B timing measurement, run with `--nocapture`: a synthetic
    /// 32 MiB multi-flavour clipboard staged and restored. `aggregate_peak`
    /// is what the old whole-snapshot path held at once; the streaming path
    /// never calls it. No per-flavour peak is asserted: the restore backend
    /// necessarily holds every published item until its single write, so
    /// such an assertion could never fail.
    #[test]
    fn staged_snapshot_timing_measurement_32_mib() {
        const FLAVOUR: usize = 8 * 1024 * 1024;
        let items: Vec<Vec<(String, Vec<u8>)>> = (0..4_u8)
            .map(|index| vec![(format!("com.example.flavour-{index}"), vec![index; FLAVOUR])])
            .collect();
        let (elapsed, aggregate_peak, gauge, _fake) = run_staged_round_trip(items);
        println!("staged snapshot 32 MiB: elapsed={elapsed:?} aggregate_peak={aggregate_peak}");
        assert_eq!(
            gauge.aggregate_restores, 0,
            "the restore must stream, not rebuild the whole snapshot"
        );
    }

    #[tokio::test]
    async fn paste_hold_awaits_the_timer_without_blocking_the_runtime() {
        // Current-thread runtime (tokio::test's default): a blocking sleep
        // inside the hold would starve the ticker, so observing a tick
        // before the hold returns proves the hold yielded to the runtime.
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let ticks = Arc::new(AtomicUsize::new(0));
        let ticker = {
            let ticks = Arc::clone(&ticks);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    ticks.fetch_add(1, Ordering::SeqCst);
                }
            })
        };
        sleep_paste_hold(None, Duration::from_millis(150)).await;
        let seen = ticks.load(Ordering::SeqCst);
        ticker.abort();
        assert!(
            seen >= 1,
            "the hold must yield to the runtime, saw {seen} ticks"
        );
    }

    #[tokio::test]
    async fn slow_keystroke_runner_keeps_the_runtime_responsive() {
        // Current-thread runtime: the keystroke run must go to the
        // blocking pool, so the ticker keeps firing while a slow runner
        // occupies its thread.
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().expect("temp dir");
        let agent = Agent::new(
            AgentConfig::new("127.0.0.1:9", "token", dir.path().to_path_buf()),
            Box::new(FakePasteboard::new()),
        )
        .with_keystroke_runner(|_path| {
            std::thread::sleep(Duration::from_millis(250));
            true
        });
        let text_file = dir.path().join("input-type.txt");
        fs::write(&text_file, "slow").expect("staged text");
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticker = {
            let ticks = Arc::clone(&ticks);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    ticks.fetch_add(1, Ordering::SeqCst);
                }
            })
        };
        assert!(agent.run_keystroke_fallback(&text_file).await);
        let seen = ticks.load(Ordering::SeqCst);
        ticker.abort();
        assert!(
            seen >= 3,
            "the keystroke run must yield to the runtime, saw {seen} ticks"
        );
    }

    #[tokio::test]
    async fn injected_hold_sleeper_replaces_the_timer() {
        let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&recorded);
        let mut sleeper: HoldSleeper = Box::new(move |hold| {
            sink.lock().expect("recorded holds").push(hold);
        });
        sleep_paste_hold(Some(&mut sleeper), Duration::from_millis(1200)).await;
        assert_eq!(
            *recorded.lock().expect("recorded holds"),
            vec![Duration::from_millis(1200)]
        );
    }

    #[test]
    fn base64_decode_line_matches_the_core_lenient_decoder() {
        // Pin the guest mirror to the host-side canonical decoder
        // (`reims-core` is a dev-dependency only: the guest binary keeps
        // no production core dependency).
        for input in [
            &b""[..],
            b"YQ==",
            b"YQ",
            b"YWI=",
            b"YWI",
            b"aGVsbG8=",
            b"aGVsbG8",
            b"Y=W=I",
            b"Y",
            b"8J+agA==",
            b"a!b",
            b"****",
        ] {
            assert_eq!(
                base64_decode_line(input),
                reims_core::units::base64_decode_lenient(input),
                "{input:?}"
            );
        }
    }
}
