//! Guest-to-host file uploads: the copy path and the drag path with folder
//! expansion and manifest hand-off, split out of typed.rs for the line cap.

use super::typed::write_marker;
use super::*;

struct UploadEntry {
    path: String,
    size: u64,
    base: String,
    upload_name: String,
}

impl Agent {
    /// Uploads every file on the guest pasteboard to the bridge file
    /// portal and registers them as ONE files payload (the shell
    /// `sync_guest_files`). `change_count` is the pasteboard count
    /// at detection: the dedup signature covers cc + each
    /// `path|size|mtime`, so re-copying the same unchanged file (new
    /// cc) uploads again. Files staged under
    /// `~/ReimsClipboard-*` (our own host-applied payloads) are
    /// never re-uploaded.
    pub(super) async fn sync_guest_files(
        &mut self,
        change_count: u64,
        paths: &[String],
        drag: bool,
    ) {
        if drag {
            self.sync_guest_drag(change_count, paths).await;
            return;
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum WorkStatus {
            Ok,
            Dir,
            Missing,
        }
        struct WorkEntry {
            path: String,
            size: u64,
            status: WorkStatus,
            echo: bool,
        }
        let home = self.config.home_dir().to_path_buf();
        let count = paths.len();
        // Pass 1: signature + per-file status.
        let mut sig_input = format!("cc={change_count}");
        let mut total_size: u64 = 0;
        let mut first_name = String::new();
        let mut all_echo = true;
        let mut work: Vec<WorkEntry> = Vec::new();
        for path_text in paths {
            if path_text.is_empty() {
                continue;
            }
            let echo = is_reims_staged_path(&home, path_text);
            if !echo {
                all_echo = false;
                if first_name.is_empty() {
                    first_name = path_basename(path_text).to_owned();
                }
            }
            let metadata = fs::metadata(path_text);
            let (size, status) = match &metadata {
                Ok(metadata) if metadata.is_file() => {
                    let mtime = metadata
                        .modified()
                        .ok()
                        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |duration| duration.as_secs());
                    sig_input.push_str(&format!("{path_text}|{}|{mtime}", metadata.len()));
                    (metadata.len(), WorkStatus::Ok)
                }
                Ok(metadata) if metadata.is_dir() => {
                    sig_input.push_str(&format!("{path_text}|dir"));
                    (0, WorkStatus::Dir)
                }
                _ => {
                    sig_input.push_str(&format!("{path_text}|missing"));
                    (0, WorkStatus::Missing)
                }
            };
            if status == WorkStatus::Ok {
                total_size = total_size.saturating_add(size);
            }
            work.push(WorkEntry {
                path: path_text.clone(),
                size,
                status,
                echo,
            });
        }
        let sig = cksum_signature(&sig_input);
        if read_state_text(&self.state_path("clipboard-guest-files.hash")) == sig {
            return;
        }
        if all_echo {
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        if count > GUEST_FILES_MAX_COUNT {
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            self.guest_note_reject(&first_name, total_size, "too-many-files");
            return;
        }
        // Policy gate: refuse ONCE per pasteboard copy (the reject
        // marker), leaving the signature unstored so enabling files
        // uploads this same copy on a later tick.
        if !self.policy.guest_upload_allowed("files") {
            let marker = format!("{sig}|policy-files-off");
            if read_state_text(&self.state_path("clipboard-guest-files.reject")) != marker {
                write_marker(self.state_path("clipboard-guest-files.reject"), &marker);
                self.guest_note_reject(&first_name, total_size, "policy-files-off");
            }
            return;
        }
        if self.retry_backed_off("clipboard-guest-files.retry", &sig) {
            return;
        }
        let guest_counter = read_number_file(&self.state_path("clipboard-guest-counter"), 0);
        let guest_counter_next = guest_counter.saturating_add(1);
        // Pass 2: classify. Permanent per-file problems (folder,
        // missing, unregistrable name) are refused visibly for just
        // that file; the rest of the batch still uploads.
        let mut uploads: Vec<UploadEntry> = Vec::new();
        let mut used_names: Vec<String> = Vec::new();
        let mut upload_bytes_total: u64 = 0;
        let mut first_upload_base = String::new();
        let mut first_upload_path = String::new();
        for entry in &work {
            if entry.echo {
                continue;
            }
            let base = path_basename(&entry.path).to_owned();
            match entry.status {
                WorkStatus::Dir => {
                    self.guest_note_reject(&base, 0, "is-dir");
                    continue;
                }
                WorkStatus::Missing => {
                    self.guest_note_reject(&base, 0, "missing");
                    continue;
                }
                WorkStatus::Ok => {}
            }
            if !guest_clip_name_ok(&base) {
                self.guest_note_reject(&base, entry.size, "bad-name");
                continue;
            }
            // Original basename; an intra-batch collision (the same
            // name copied from different folders) takes the macOS
            // ` copy` / ` copy 2` names instead - the shared
            // `unique_macos_name` scheme, which also records the
            // chosen name in `used_names`.
            let upload_name = unique_macos_name(&base, &mut used_names);
            if upload_name.len() > 255 {
                used_names.pop();
                self.guest_note_reject(&base, entry.size, "bad-name");
                continue;
            }
            if first_upload_base.is_empty() {
                first_upload_base.clone_from(&base);
                first_upload_path.clone_from(&entry.path);
            }
            upload_bytes_total = upload_bytes_total.saturating_add(entry.size);
            uploads.push(UploadEntry {
                path: entry.path.clone(),
                size: entry.size,
                base,
                upload_name,
            });
        }
        if uploads.is_empty() {
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        if upload_bytes_total > GUEST_FILES_MAX_TOTAL_BYTES {
            self.guest_note_reject(&first_upload_base, upload_bytes_total, "too-large");
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        self.overlay_note_event_full(
            "g2h",
            "files",
            &first_upload_base,
            upload_bytes_total,
            "ok",
            "",
            "started",
            HOST_CLIPBOARD_DEST,
            "copy",
            "",
        );
        let upload_id_text = guest_counter_next.to_string();
        if !self
            .upload_entries(&uploads, &upload_id_text, &sig, "copy")
            .await
        {
            return;
        }
        let names: Vec<String> = uploads
            .iter()
            .map(|entry| entry.upload_name.clone())
            .collect();
        let client = self.client.clone();
        match client
            .register_from_files_with_requested_id(&names, guest_counter_next, false)
            .await
        {
            Err(_) => {
                self.record_retry_after("clipboard-guest-files.retry", &sig);
                self.guest_note_reject(&first_upload_base, upload_bytes_total, "register-failed");
            }
            Ok(server_id) => {
                self.finish_guest_upload(
                    &sig,
                    &uploads,
                    guest_counter_next,
                    server_id,
                    &first_upload_base,
                    &first_upload_path,
                    upload_bytes_total,
                    "copy",
                );
            }
        }
    }

    /// Drags are uploaded with folder expansion and the manifest watcher:
    /// files stream to the portal, the manifest maps them to their logical
    /// tree, and the launcher rebuilds folders before marking the engine's
    /// request ready.
    async fn sync_guest_drag(&mut self, change_count: u64, paths: &[String]) {
        let home = self.config.home_dir().to_path_buf();
        let batch = drag_files::collect(paths, &home);
        let mut sig_input = format!("cc={change_count} drag=true");
        for part in &batch.sig_parts {
            sig_input.push('|');
            sig_input.push_str(part);
        }
        let sig = cksum_signature(&sig_input);
        if read_state_text(&self.state_path("clipboard-guest-files.hash")) == sig {
            return;
        }
        if batch.all_echo {
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        if paths.len() > GUEST_FILES_MAX_COUNT || batch.overflow {
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            self.guest_note_reject(&batch.first_name, batch.total_bytes, "too-many-files");
            return;
        }
        if !self.policy.guest_upload_allowed("files") {
            let marker = format!("{sig}|policy-files-off");
            if read_state_text(&self.state_path("clipboard-guest-files.reject")) != marker {
                write_marker(self.state_path("clipboard-guest-files.reject"), &marker);
                self.guest_note_reject(&batch.first_name, batch.total_bytes, "policy-files-off");
            }
            return;
        }
        if self.retry_backed_off("clipboard-guest-files.retry", &sig) {
            return;
        }
        for (name, bytes, tag) in &batch.rejected {
            self.guest_note_reject(name, *bytes, tag);
        }
        if batch.files.is_empty() && batch.dirs.is_empty() {
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        if batch.total_bytes > GUEST_FILES_MAX_TOTAL_BYTES {
            self.guest_note_reject(&batch.first_name, batch.total_bytes, "too-large");
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        let guest_counter = read_number_file(&self.state_path("clipboard-guest-counter"), 0);
        let guest_counter_next = guest_counter.saturating_add(1);
        let manifest = drag_files::render_manifest(guest_counter_next, &batch);
        let drag_via_watcher = self
            .upload_drag_manifest(&manifest, guest_counter_next)
            .await;
        if batch.extended && !drag_via_watcher {
            self.record_retry_after("clipboard-guest-files.retry", &sig);
            self.guest_note_reject(&batch.first_name, batch.total_bytes, "manifest-failed");
            return;
        }
        let uploads: Vec<UploadEntry> = batch
            .files
            .iter()
            .map(|file| UploadEntry {
                path: file.source.clone(),
                size: file.size,
                base: file.display.clone(),
                upload_name: file.upload_name.clone(),
            })
            .collect();
        let first_upload_base = uploads
            .first()
            .map_or_else(|| batch.first_name.clone(), |entry| entry.base.clone());
        let first_upload_path = uploads
            .first()
            .map(|entry| entry.path.clone())
            .unwrap_or_default();
        let upload_bytes_total = batch.total_bytes;
        if uploads.is_empty() {
            // Only empty folders: the manifest already describes them.
            self.clear_retry_record("clipboard-guest-files.retry", &sig);
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        self.overlay_note_event_full(
            "g2h",
            "files",
            &first_upload_base,
            upload_bytes_total,
            "ok",
            "",
            "started",
            HOST_CLIPBOARD_DEST,
            "drag",
            "",
        );
        let upload_count = uploads.len();
        let upload_id_text = guest_counter_next.to_string();
        if !self
            .upload_entries(&uploads, &upload_id_text, &sig, "drag")
            .await
        {
            return;
        }
        if drag_via_watcher {
            // The launcher's drag-ingress watcher owns these staging files:
            // it copies them over its placeholders and marks the request
            // ready. No clipboard payload is registered.
            self.clear_retry_record("clipboard-guest-files.retry", &sig);
            write_marker(self.state_path("clipboard-guest-files.hash"), &sig);
            for _ in 0..upload_count {
                self.bump_counter("guest_files_uploaded");
            }
            let dim = journal::png_dimensions_of_file(Path::new(&first_upload_path));
            self.overlay_note_event_full(
                "g2h",
                "files",
                &first_upload_base,
                upload_bytes_total,
                "ok",
                "",
                "done",
                HOST_CLIPBOARD_DEST,
                "drag",
                &dim,
            );
            return;
        }
        // Flat drags can still fall back to the typed files payload when
        // the manifest watcher upload failed.
        let names: Vec<String> = uploads
            .iter()
            .map(|entry| entry.upload_name.clone())
            .collect();
        let client = self.client.clone();
        match client
            .register_from_files_with_requested_id(&names, guest_counter_next, true)
            .await
        {
            Err(_) => {
                self.record_retry_after("clipboard-guest-files.retry", &sig);
                self.guest_note_reject(&first_upload_base, upload_bytes_total, "register-failed");
            }
            Ok(server_id) => {
                self.finish_guest_upload(
                    &sig,
                    &uploads,
                    guest_counter_next,
                    server_id,
                    &first_upload_base,
                    &first_upload_path,
                    upload_bytes_total,
                    "drag",
                );
            }
        }
    }

    /// Streams each upload entry to the portal; on cancel/failure records the
    /// matching marker/reject and returns false, cleaning the overlay state.
    async fn upload_entries(
        &mut self,
        uploads: &[UploadEntry],
        upload_id_text: &str,
        sig: &str,
        method: &str,
    ) -> bool {
        let upload_count = uploads.len();
        for (index, entry) in uploads.iter().enumerate() {
            self.overlay_transfer_set(
                "g2h",
                "files",
                &entry.base,
                u64::try_from(index + 1).unwrap_or(0),
                u64::try_from(upload_count).unwrap_or(0),
                0,
                entry.size,
            );
            let max_time = if entry.size <= GUEST_UPLOAD_SMALL_LIMIT {
                GUEST_UPLOAD_SMALL_MAX_TIME
            } else {
                GUEST_UPLOAD_LARGE_MAX_TIME
            };
            let client = self.client.clone();
            let portal_path = format!("/files/{}", percent_encode_segment(&entry.upload_name));
            let src = PathBuf::from(&entry.path);
            let mut result = client
                .post_file_streaming_with_headers(
                    &portal_path,
                    &src,
                    max_time,
                    &[(PORTAL_UPLOAD_ID_HEADER, upload_id_text)],
                    |_sent| {
                        self.overlay_write_state();
                        self.overlay_take_cancel()
                    },
                )
                .await;
            for attempt in 1..3_u64 {
                let transient = match &result {
                    Err(ExchangeError::Status { status, .. }) => *status >= 500,
                    Err(_) => true,
                    Ok(_) => false,
                };
                if !transient {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500 * attempt)).await;
                result = client
                    .post_file_streaming_with_headers(
                        &portal_path,
                        &src,
                        max_time,
                        &[(PORTAL_UPLOAD_ID_HEADER, upload_id_text)],
                        |_sent| {
                            self.overlay_write_state();
                            self.overlay_take_cancel()
                        },
                    )
                    .await;
            }
            match result {
                Ok(TransferOutcome::Cancelled { .. }) => {
                    self.overlay_transfer_clear();
                    write_marker(self.state_path("clipboard-guest-files.hash"), sig);
                    self.guest_note_reject(&entry.base, entry.size, "cancelled");
                    return false;
                }
                Ok(TransferOutcome::Completed { .. }) => {
                    let dim = journal::png_dimensions_of_file(Path::new(&entry.path));
                    self.overlay_note_event_full(
                        "g2h",
                        "files",
                        &entry.base,
                        entry.size,
                        "ok",
                        "",
                        "progress",
                        HOST_CLIPBOARD_DEST,
                        method,
                        &dim,
                    );
                }
                Err(_) => {
                    self.overlay_transfer_clear();
                    self.record_retry_after("clipboard-guest-files.retry", sig);
                    self.guest_note_reject(&entry.base, entry.size, "upload-failed");
                    return false;
                }
            }
        }
        self.overlay_transfer_clear();
        true
    }

    /// Records a registered typed files payload and logs its done event.
    #[expect(
        clippy::too_many_arguments,
        reason = "the registered payload's identity, markers and overlay copy travel together"
    )]
    fn finish_guest_upload(
        &mut self,
        sig: &str,
        uploads: &[UploadEntry],
        guest_counter_next: u64,
        server_id: u64,
        first_upload_base: &str,
        first_upload_path: &str,
        upload_bytes_total: u64,
        method: &str,
    ) {
        self.clear_retry_record("clipboard-guest-files.retry", sig);
        write_marker(
            self.state_path("clipboard-guest-counter"),
            guest_counter_next.to_string(),
        );
        clip_echo::record_upload(
            &self.state_path(clip_echo::SENT_STATE),
            server_id,
            uploads
                .iter()
                .map(|entry| (entry.upload_name.as_str(), entry.size)),
        );
        write_marker(
            self.state_path("clipboard-host-last-id"),
            server_id.to_string(),
        );
        write_marker(self.state_path("clipboard-guest-files.hash"), sig);
        for _ in 0..uploads.len() {
            self.bump_counter("guest_files_uploaded");
        }
        let dim = journal::png_dimensions_of_file(Path::new(first_upload_path));
        self.overlay_note_event_full(
            "g2h",
            "files",
            first_upload_base,
            upload_bytes_total,
            "ok",
            "",
            "done",
            HOST_CLIPBOARD_DEST,
            method,
            &dim,
        );
    }
}
