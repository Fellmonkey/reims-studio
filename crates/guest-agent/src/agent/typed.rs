//! Typed clipboard exchange (phase 2b): the guest-to-host files
//! upload and the host-to-guest typed files/image applies, with
//! their shared precheck, the timeout-after-write probes and the
//! staging-dir pruning. Split out of the former single-file
//! agent module for the workspace source-files line cap; these
//! stay impl Agent methods in a sibling module, so field and
//! helper access is unchanged. The guest-to-host image upload
//! and the typed text apply stay in the parent module.

use super::*;

/// Persists one marker file and reports (never hides) a failure: a lost
/// marker makes the next tick repeat the work it was meant to suppress
/// (re-apply or re-upload the same clipboard item), so the error must
/// reach the agent log instead of being discarded.
pub(super) fn write_marker(path: PathBuf, contents: impl AsRef<[u8]>) {
    if let Err(error) = fs::write(&path, contents) {
        eprintln!(
            "guest-agent: marker {} not written: {error}",
            path.display()
        );
    }
}

impl Agent {
    /// Shared typed-apply pre-checks for files/image (the head of
    /// each shell branch): policy gate, the once-per-id dedup
    /// against `clipboard-host-last-id`, the echo ledger (a files
    /// payload that is one of our own uploads is never applied back,
    /// whatever the marker says - see `clip_echo`), the
    /// user-cancelled marker (a cancelled payload is not silently
    /// re-downloaded; a new host post is), and the 60 s retry gate —
    /// which records the attempt before any download, so a
    /// failed/wedged apply cannot re-run every tick.
    fn typed_apply_precheck(&self, meta: &ClipboardMetaWire, typed_last_id: u64) -> bool {
        let meta_id = meta.id;
        if !self.policy.host_apply_allowed(&meta.kind) || meta_id == typed_last_id {
            return false;
        }
        if clip_echo::is_own_payload(&self.state_path(clip_echo::SENT_STATE), meta) {
            return false;
        }
        if read_state_text(&self.state_path("clipboard-host-cancelled")) == meta_id.to_string() {
            return false;
        }
        self.retry_gate("clipboard-host-retry", &meta_id.to_string())
    }

    /// The typed files apply (the shell `apply_typed_from_host`
    /// files branch): each file downloads into
    /// `~/ReimsClipboard-<id>/<name>.part` with overlay progress and
    /// cancel polling, is renamed into place only at the
    /// meta-advertised size (unknown/0 from an older bridge: curl
    /// success is enough), and only then published to the pasteboard
    /// as file URLs. A clipboard copy or a launcher send stays on the
    /// pasteboard: the user pastes where they want (never auto-deliver
    /// into a Finder window or the Desktop). With no usable pasteboard at
    /// all the shared folder receives the payload instead of losing it. A
    /// size mismatch or a failed download refuses the whole payload
    /// before any write and never records it as applied.
    pub(super) async fn apply_typed_files_from_host(
        &mut self,
        meta: &ClipboardMetaWire,
        typed_last_id: u64,
    ) {
        let meta_id = meta.id;
        if !self.typed_apply_precheck(meta, typed_last_id) {
            return;
        }
        let method = journal::meta_method(meta);
        let download_dir = self
            .config
            .home_dir()
            .join(format!("ReimsClipboard-{meta_id}"));
        // Payload isolation: the staging dir is wiped first, so it
        // holds exactly this payload's files even when the id is
        // reused (a bridge restart reassigns ids from 1 over a
        // guest home that still holds the old session's dirs).
        // Delivery below always uses `downloaded_paths` — the
        // payload's own list — never a listing of this directory.
        let _ = fs::remove_dir_all(&download_dir);
        let _ = fs::create_dir_all(&download_dir);
        let total_file_count = u64::try_from(meta.files.len()).unwrap_or(0);
        let expected_total_bytes: u64 = meta
            .files
            .iter()
            .fold(0_u64, |sum, file| sum.saturating_add(file.size));
        let first_name = meta
            .files
            .first()
            .map_or_else(String::new, |file| file.name.clone());
        let mut download_ok = true;
        let mut file_count: u64 = 0;
        let mut dl_bytes_done: u64 = 0;
        let mut downloaded_paths: Vec<PathBuf> = Vec::new();
        let mut started = false;
        let mut cancelled = false;
        let mut cancelled_bytes: u64 = 0;
        let mut cancelled_name = String::new();
        let mut first_dim = String::new();
        for file in &meta.files {
            let dl_expected = file.size;
            if !is_safe_download_name(&file.name) {
                download_ok = false;
                continue;
            }
            file_count = file_count.saturating_add(1);
            let dl_path = download_dir.join(&file.name);
            let mut part_os = dl_path.as_os_str().to_owned();
            part_os.push(".part");
            let dl_part = PathBuf::from(part_os);
            let _ = fs::remove_file(&dl_part);
            if !started {
                started = true;
                self.overlay_note_event_full(
                    "h2g",
                    "files",
                    &file.name,
                    expected_total_bytes,
                    "ok",
                    "",
                    "started",
                    "",
                    method,
                    "",
                );
            }
            self.overlay_transfer_set(
                "h2g",
                "files",
                &file.name,
                file_count,
                total_file_count,
                0,
                dl_expected,
            );
            let client = self.client.clone();
            let bytes_path = format!(
                "/clipboard/bytes/{meta_id}/{}",
                percent_encode_segment(&file.name)
            );
            let result = client
                .download_to_file(&bytes_path, &dl_part, |bytes| {
                    self.overlay_transfer_set_bytes(bytes);
                    self.overlay_write_state();
                    self.overlay_take_cancel()
                })
                .await;
            match result {
                Ok(TransferOutcome::Cancelled { bytes }) => {
                    cancelled = true;
                    cancelled_bytes = bytes;
                    cancelled_name.clone_from(&file.name);
                    let _ = fs::remove_file(&dl_part);
                    break;
                }
                Ok(TransferOutcome::Completed { bytes }) => {
                    let dl_actual = fs::metadata(&dl_part).map_or(bytes, |m| m.len());
                    if dl_expected > 0 && dl_actual != dl_expected {
                        download_ok = false;
                        let _ = fs::remove_file(&dl_part);
                        continue;
                    }
                    if fs::rename(&dl_part, &dl_path).is_err() {
                        download_ok = false;
                        continue;
                    }
                    dl_bytes_done = dl_bytes_done.saturating_add(dl_actual);
                    let dim = journal::png_dimensions_of_file(&dl_path);
                    if first_dim.is_empty() {
                        first_dim.clone_from(&dim);
                    }
                    downloaded_paths.push(dl_path);
                    self.overlay_note_event_full(
                        "h2g", "files", &file.name, dl_actual, "ok", "", "progress", "", method,
                        &dim,
                    );
                }
                Err(_) => {
                    download_ok = false;
                    let _ = fs::remove_file(&dl_part);
                    continue;
                }
            }
        }
        self.overlay_transfer_clear();
        if cancelled {
            // User cancelled: nothing from this payload reaches the
            // pasteboard; the cancelled-id marker keeps later ticks
            // from re-downloading it until the host posts a new id.
            write_marker(
                self.state_path("clipboard-host-cancelled"),
                meta_id.to_string(),
            );
            self.note_typed_failure("typed_files_failed", &meta_id.to_string());
            self.overlay_last_error = String::from("cancelled");
            self.overlay_note_event_full(
                "h2g",
                "files",
                &cancelled_name,
                cancelled_bytes,
                "failed",
                "cancelled",
                "done",
                "",
                method,
                "",
            );
            return;
        }
        if download_ok && file_count > 0 {
            // Applying phase: keep the panel honest while the
            // probe+write below run (download bytes are complete).
            self.overlay_transfer_set(
                "h2g",
                "files",
                &first_name,
                file_count,
                total_file_count,
                dl_bytes_done,
                expected_total_bytes,
            );
            self.overlay_write_state();
            // Capture the changeCount before applying so a
            // timeout-after-write can be probed instead of counted
            // as a failure.
            let cc_before = self.pasteboard.probe().ok().map(|probe| probe.change_count);
            // Pasteboard delivery only, for every method: the files go on
            // the pasteboard so the user pastes where they want (the
            // Finder front window - visible or minimized - is never an
            // implicit destination). The staging files stay referenced by
            // the pasteboard until the next apply supersedes them.
            // The journal destination is the frontmost application at
            // apply time, or the share when that is the last resort.
            let mut delivery_dest = self.pasteboard_dest();
            let mut typed_applied = self.pasteboard.write_files(&downloaded_paths).is_ok();
            if !typed_applied && self.timeout_write_landed_files(cc_before, &downloaded_paths) {
                typed_applied = true;
            }
            // No usable pasteboard (no desktop session): the mounted
            // share is the last-resort delivery so the payload still
            // reaches the host instead of being lost.
            if !typed_applied
                && self.pasteboard.probe().is_err()
                && let Some(share) = finder::share_folder(self.config.home_dir())
                && finder::deliver_files_to_folder(&downloaded_paths, &share)
            {
                let _ = fs::remove_dir_all(&download_dir);
                delivery_dest = share.to_string_lossy().into_owned();
                typed_applied = true;
            }
            self.overlay_transfer_clear();
            if typed_applied {
                // Record the applied id: the longpoll position advances
                // from it, so this payload is never re-applied and cannot
                // clobber copies the user made meanwhile.
                write_marker(
                    self.state_path("clipboard-host-last-id"),
                    meta_id.to_string(),
                );
                self.clear_retry_record("clipboard-host-retry", &meta_id.to_string());
                // Prune to exactly the live delivery: the pasteboard
                // path keeps only this payload's dir (the pasteboard
                // references it).
                self.prune_old_clipboard_dirs(&download_dir);
                self.bump_counter("typed_files_applied");
                self.overlay_note_event_full(
                    "h2g",
                    "files",
                    &first_name,
                    dl_bytes_done,
                    "ok",
                    "",
                    "done",
                    &delivery_dest,
                    method,
                    &first_dim,
                );
                let last = self.pbpaste_safe();
                self.last.clone_from(&last);
                self.seen_text.clone_from(&last);
            } else {
                self.note_typed_failure("typed_files_failed", &meta_id.to_string());
                self.overlay_note_event_full(
                    "h2g",
                    "files",
                    &first_name,
                    dl_bytes_done,
                    "failed",
                    "apply-failed",
                    "done",
                    &delivery_dest,
                    method,
                    &first_dim,
                );
            }
        } else if file_count > 0 {
            self.note_typed_failure("typed_files_failed", &meta_id.to_string());
            self.overlay_note_event_full(
                "h2g",
                "files",
                &first_name,
                dl_bytes_done,
                "failed",
                "download-failed",
                "done",
                "",
                method,
                &first_dim,
            );
        }
    }

    /// The typed image apply (the shell `apply_typed_from_host`
    /// image branch): background `.part` download with the same
    /// progress/cancel polling, renamed only at the meta `size=`
    /// byte count, written to the pasteboard, echo-hash seeded so
    /// capturing it back is not uploaded as a new payload, then
    /// recorded. Bytes identical to the last guest upload are our own
    /// payload coming back — consume and record, never re-apply.
    pub(super) async fn apply_typed_image_from_host(
        &mut self,
        meta: &ClipboardMetaWire,
        typed_last_id: u64,
    ) {
        let meta_id = meta.id;
        if !self.typed_apply_precheck(meta, typed_last_id) {
            return;
        }
        let method = journal::meta_method(meta);
        let host_png_file = self.state_path("clipboard-host.png");
        let mut part_os = host_png_file.as_os_str().to_owned();
        part_os.push(".part");
        let img_part = PathBuf::from(part_os);
        let _ = fs::remove_file(&img_part);
        let meta_size = meta.size.unwrap_or(0);
        self.overlay_transfer_set("h2g", "image", "image", 1, 1, 0, meta_size);
        self.overlay_note_event_full(
            "h2g", "image", "image", meta_size, "ok", "", "started", "", method, "",
        );
        let client = self.client.clone();
        let result = client
            .download_to_file("/clipboard/image", &img_part, |bytes| {
                self.overlay_transfer_set_bytes(bytes);
                self.overlay_write_state();
                self.overlay_take_cancel()
            })
            .await;
        self.overlay_transfer_clear();
        let downloaded_bytes = match result {
            Ok(TransferOutcome::Cancelled { bytes }) => {
                let _ = fs::remove_file(&img_part);
                write_marker(
                    self.state_path("clipboard-host-cancelled"),
                    meta_id.to_string(),
                );
                self.note_typed_failure("typed_image_failed", &meta_id.to_string());
                self.overlay_last_error = String::from("cancelled");
                self.overlay_note_event_full(
                    "h2g",
                    "image",
                    "image",
                    bytes,
                    "failed",
                    "cancelled",
                    "done",
                    "",
                    method,
                    "",
                );
                return;
            }
            Ok(TransferOutcome::Completed { bytes }) => bytes,
            Err(_) => {
                let _ = fs::remove_file(&img_part);
                self.note_typed_failure("typed_image_failed", &meta_id.to_string());
                self.overlay_note_event_full(
                    "h2g",
                    "image",
                    "image",
                    0,
                    "failed",
                    "download-failed",
                    "done",
                    "",
                    method,
                    "",
                );
                return;
            }
        };
        let img_actual = fs::metadata(&img_part).map_or(downloaded_bytes, |m| m.len());
        if meta_size > 0 && img_actual != meta_size {
            let dim = journal::png_dimensions_of_file(&img_part);
            let _ = fs::remove_file(&img_part);
            self.note_typed_failure("typed_image_failed", &meta_id.to_string());
            self.overlay_note_event_full(
                "h2g",
                "image",
                "image",
                img_actual,
                "failed",
                "download-failed",
                "done",
                "",
                method,
                &dim,
            );
            return;
        }
        if fs::rename(&img_part, &host_png_file).is_err() {
            self.note_typed_failure("typed_image_failed", &meta_id.to_string());
            let dim = journal::png_dimensions_of_file(&img_part);
            self.overlay_note_event_full(
                "h2g",
                "image",
                "image",
                img_actual,
                "failed",
                "download-failed",
                "done",
                "",
                method,
                &dim,
            );
            return;
        }
        let dim = journal::png_dimensions_of_file(&host_png_file);
        self.overlay_note_event_full(
            "h2g", "image", "image", img_actual, "ok", "", "progress", "", method, &dim,
        );
        let host_png_bytes = fs::read(&host_png_file).unwrap_or_default();
        // An unreadable/empty download has no checksum (the shell
        // `file_checksum` prints nothing when the file cannot be
        // read), so it can neither echo-match nor seed the hash.
        let host_png_sum = if host_png_bytes.is_empty() {
            String::new()
        } else {
            file_checksum_bytes(&host_png_bytes)
        };
        // Own echo: bytes identical to the last guest upload are our
        // own payload coming back — record, never re-apply.
        if !host_png_sum.is_empty()
            && host_png_sum == read_state_text(&self.state_path(clip_echo::IMAGE_ECHO_STATE))
        {
            write_marker(
                self.state_path("clipboard-host-last-id"),
                meta_id.to_string(),
            );
            self.clear_retry_record("clipboard-host-retry", &meta_id.to_string());
            return;
        }
        // Capture the changeCount before applying (timeout-after-write
        // probe below, as in the files branch).
        let cc_before = self.pasteboard.probe().ok().map(|probe| probe.change_count);
        let write_result = self.pasteboard.write_image_png(&host_png_bytes);
        let mut typed_applied = write_result.is_ok();
        if !typed_applied && self.timeout_write_landed_image(cc_before, &host_png_sum) {
            typed_applied = true;
        }
        if typed_applied {
            // Record the applied id (see the files branch): a lost
            // record must not cause a re-apply over interim user copies.
            write_marker(
                self.state_path("clipboard-host-last-id"),
                meta_id.to_string(),
            );
            self.clear_retry_record("clipboard-host-retry", &meta_id.to_string());
            let applied_bytes = fs::read(&host_png_file).unwrap_or_default();
            let applied_sum = if applied_bytes.is_empty() {
                String::new()
            } else {
                file_checksum_bytes(&applied_bytes)
            };
            if !applied_sum.is_empty() {
                // Seed the guest-to-host image hash with the bytes
                // just applied so capturing this same pasteboard
                // image is not uploaded straight back.
                write_marker(self.state_path(clip_echo::IMAGE_ECHO_STATE), &applied_sum);
            }
            self.bump_counter("typed_image_applied");
            let done_bytes = fs::metadata(&host_png_file).map_or(img_actual, |m| m.len());
            let dest = self.pasteboard_dest();
            let dim = journal::png_dimensions(&applied_bytes);
            self.overlay_note_event_full(
                "h2g", "image", "image", done_bytes, "ok", "", "done", &dest, method, &dim,
            );
            let last = self.pbpaste_safe();
            self.last.clone_from(&last);
            self.seen_text.clone_from(&last);
        } else {
            self.note_typed_failure("typed_image_failed", &meta_id.to_string());
            let dest = self.pasteboard_dest();
            let dim = journal::png_dimensions(&host_png_bytes);
            self.overlay_note_event_full(
                "h2g",
                "image",
                "image",
                0,
                "failed",
                "apply-failed",
                "done",
                &dest,
                method,
                &dim,
            );
        }
    }

    /// Decides whether a timed-out typed files write actually
    /// landed (the shell `timeout_write_landed` files shape): the
    /// changeCount captured before the write must have moved AND
    /// the pasteboard path SET must equal the expected downloaded
    /// set — a different file copy made meanwhile must not read as
    /// landed.
    fn timeout_write_landed_files(
        &self,
        cc_before: Option<i64>,
        expected_paths: &[PathBuf],
    ) -> bool {
        let Some(before) = cc_before.filter(|cc| *cc >= 0) else {
            return false;
        };
        let Ok(probe) = self.pasteboard.probe() else {
            return false;
        };
        if probe.change_count < 0 || probe.change_count == before {
            return false;
        }
        let mut expected: Vec<String> = expected_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        expected.sort();
        let mut actual: Vec<String> = probe.file_paths().to_vec();
        actual.sort();
        expected == actual
    }

    /// The image shape of `timeout_write_landed`: the changeCount
    /// must have moved AND the pasteboard image bytes (through the
    /// trait's probe-temp equivalent, `image_png`) must checksum
    /// exactly like the downloaded host PNG. Same conservative
    /// limitation as the shell: a re-encoded representation whose
    /// bytes differ reads as NOT landed.
    fn timeout_write_landed_image(&self, cc_before: Option<i64>, expected_sum: &str) -> bool {
        if expected_sum.is_empty() {
            return false;
        }
        let Some(before) = cc_before.filter(|cc| *cc >= 0) else {
            return false;
        };
        let Ok(probe) = self.pasteboard.probe() else {
            return false;
        };
        if probe.change_count < 0 || probe.change_count == before {
            return false;
        }
        match self.pasteboard.image_png() {
            Ok(Some(bytes)) if !bytes.is_empty() => file_checksum_bytes(&bytes) == expected_sum,
            _ => false,
        }
    }

    /// Prunes `~/ReimsClipboard-<id>/` staging dirs after a files
    /// payload was successfully applied: keeps exactly `current`
    /// (the just-applied pasteboard payload's dir — the pasteboard
    /// references its files until the next apply supersedes them)
    /// and removes every other real staging dir. The older
    /// keep-current-plus-freshest-other retention let superseded
    /// generations live on in the guest home (and dirs from
    /// failed downloads were never pruned at all, since this ran
    /// only on success). Best effort; callers invoke this only
    /// after a successful apply.
    fn prune_old_clipboard_dirs(&self, current_dir: &Path) {
        let home = self.config.home_dir();
        let Ok(entries) = fs::read_dir(home) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("ReimsClipboard-") {
                continue;
            }
            let path = entry.path();
            if current_dir == path.as_path() {
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.file_type().is_dir() {
                continue;
            }
            let _ = fs::remove_dir_all(&path);
        }
    }
}
