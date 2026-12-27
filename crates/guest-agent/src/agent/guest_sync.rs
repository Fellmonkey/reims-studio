//! Guest-to-host typed sync: detection/change gate, file upload branch and
//! the image upload branch, split from the agent loop for the line cap.

use super::*;

/// The manifest a guest drag uploads before its files: the launcher's
/// drag-ingress watcher finds it in the portal staging directory and
/// starts the host drag while the files' bytes are still streaming.
pub(super) const DRAG_MANIFEST_NAME: &str = "reims-drag-manifest.txt";

/// True when a detection probe shows a file payload: resolved file
/// paths or any advertised file flavour (`public.file-url` /
/// `NSFilenamesPboardType`). Checking the advertised types keeps file
/// copies from slipping through as plain text even when path extraction
/// found nothing (and uploads for files/images are disabled).
fn probe_has_files(probe: &crate::Probe) -> bool {
    !probe.file_paths().is_empty()
        || probe
            .types
            .iter()
            .any(|ty| ty == crate::TYPE_FILE_URL || ty == crate::TYPE_FILENAMES)
}

impl Agent {
    /// Uploads a drag's manifest text before its files: the launcher's watcher
    /// stages placeholders from it at once and marks the engine request ready
    /// once the bytes land. A failed upload returns false so a flat drag can
    /// fall back to the normal file-payload path.
    pub(super) async fn upload_drag_manifest(
        &mut self,
        manifest: &str,
        guest_counter_next: u64,
    ) -> bool {
        let upload_id_text = guest_counter_next.to_string();
        let portal_path = format!("/files/{}", percent_encode_segment(DRAG_MANIFEST_NAME));
        let client = self.client.clone();
        let outcome = client
            .post_bytes_streaming_with_headers(
                &portal_path,
                manifest.as_bytes(),
                GUEST_UPLOAD_SMALL_MAX_TIME,
                &[(PORTAL_UPLOAD_ID_HEADER, upload_id_text.as_str())],
                |_sent| false,
            )
            .await;
        if matches!(outcome, Ok(TransferOutcome::Completed { .. })) {
            // The batch id is spent now: a failed upload retries under the
            // next one instead of reusing a staging dir whose manifest
            // already went out.
            super::typed::write_marker(
                self.state_path("clipboard-guest-counter"),
                guest_counter_next.to_string(),
            );
            true
        } else {
            false
        }
    }

    /// Guest detection and typed upload (the shell `sync_guest_typed`),
    /// change-gated; a failed probe assumes files (the safe legacy guard).
    pub(super) async fn sync_guest_typed(&mut self) {
        self.clip_has_files = false;
        // A drag in progress is the person's gesture: its files go with the
        // `drag` method, which the host turns into its own drag, and the
        // general pasteboard is not uploaded this tick.
        if let Ok(Some(drag)) = self.pasteboard.drag_probe()
            && !drag.file_paths().is_empty()
        {
            let change_count = u64::try_from(drag.change_count).unwrap_or(0);
            let paths: Vec<String> = drag.file_paths().to_vec();
            self.sync_guest_files(change_count, &paths, true).await;
            return;
        }
        if let Some(has_files) = self.change_gate.open(
            self.pasteboard.as_ref(),
            self.config.state_dir(),
            &self.policy,
        ) {
            self.clip_has_files = has_files;
            return;
        }
        let probe = match self.pasteboard.probe_detection() {
            Ok(probe) => probe,
            Err(_) => {
                self.change_gate.invalidate();
                self.clip_has_files = true;
                return;
            }
        };
        self.clip_has_files = self.change_gate.record(probe_has_files(&probe));
        if self.clip_has_files {
            let change_count = u64::try_from(probe.change_count).unwrap_or(0);
            let paths: Vec<String> = probe.file_paths().to_vec();
            self.sync_guest_files(change_count, &paths, false).await;
            return;
        }
        self.sync_guest_image().await;
    }

    /// Uploads the changed pasteboard image: PNG first, raw TIFF second.
    pub(super) async fn sync_guest_image(&mut self) {
        // Policy gate first: a forbidden image kind must not even
        // pay the capture below.
        if !self.policy.guest_upload_allowed("image") {
            return;
        }
        let captured = match self.pasteboard.image_png() {
            Ok(Some(bytes)) if !bytes.is_empty() => Some(bytes),
            _ => match self.pasteboard.image_tiff() {
                Ok(Some(bytes)) if !bytes.is_empty() => Some(bytes),
                _ => None,
            },
        };
        let Some(bytes) = captured else {
            return;
        };
        let size = bytes.len();
        if size == 0 || size > GUEST_IMAGE_MAX_BYTES {
            return;
        }
        let sig = file_checksum_bytes(&bytes);
        if read_state_text(&self.state_path(clip_echo::IMAGE_ECHO_STATE)) == sig {
            return;
        }
        if self.retry_backed_off("clipboard-guest-image.retry", &sig) {
            return;
        }
        self.overlay_transfer_set(
            "g2h",
            "image",
            "image",
            1,
            1,
            0,
            u64::try_from(size).unwrap_or(0),
        );
        let client = self.client.clone();
        let result = client
            .post_bytes_streaming(
                "/clipboard/image",
                &bytes,
                GUEST_UPLOAD_LARGE_MAX_TIME,
                |_sent| {
                    self.overlay_write_state();
                    self.overlay_take_cancel()
                },
            )
            .await;
        self.overlay_transfer_clear();
        let size_u64 = u64::try_from(size).unwrap_or(0);
        match result {
            Ok(TransferOutcome::Cancelled { .. }) => {
                // Cancelled: remember this capture so it is not
                // resent unprompted; a different image (different
                // checksum) uploads normally.
                let _ = fs::write(self.state_path(clip_echo::IMAGE_ECHO_STATE), &sig);
                self.overlay_last_error = String::from("cancelled");
                let dim = journal::png_dimensions(&bytes);
                self.overlay_note_event_full(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "failed",
                    "cancelled",
                    "done",
                    HOST_CLIPBOARD_DEST,
                    "copy",
                    &dim,
                );
            }
            Ok(TransferOutcome::Completed { .. }) => {
                let _ = fs::write(self.state_path(clip_echo::IMAGE_ECHO_STATE), &sig);
                self.clear_retry_record("clipboard-guest-image.retry", &sig);
                let dim = journal::png_dimensions(&bytes);
                self.overlay_note_event_full(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "ok",
                    "",
                    "done",
                    HOST_CLIPBOARD_DEST,
                    "copy",
                    &dim,
                );
            }
            Err(_) => {
                self.record_retry_after("clipboard-guest-image.retry", &sig);
                self.overlay_last_error = String::from("upload-failed");
                let dim = journal::png_dimensions(&bytes);
                self.overlay_note_event_full(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "failed",
                    "upload-failed",
                    "done",
                    HOST_CLIPBOARD_DEST,
                    "copy",
                    &dim,
                );
            }
        }
    }
}
