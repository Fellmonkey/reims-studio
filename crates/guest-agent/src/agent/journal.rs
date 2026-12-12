//! The overlay journal and state-snapshot channel: the event
//! ring (`overlay-events.jsonl`, trimmed to
//! [`super::OVERLAY_EVENTS_MAX`] lines), the in-flight transfer
//! record, the cancel token, and the schema-v1
//! `overlay-state.json` snapshot the panel helper polls. Split
//! out of the parent module to keep both files reviewable; the
//! `impl Agent` block here can see the parent module's private
//! state exactly like inline code.

use super::*;

impl Agent {
    /// Appends one event to the overlay ring (best effort, like the
    /// shell: visibility must never break the relay), then trims the
    /// ring to its last [`OVERLAY_EVENTS_MAX`] lines through a temp
    /// plus rename. `dir`/`kind` outside `h2g|g2h` /
    /// `text|files|image` are dropped, a result other than `ok`
    /// reads as `failed`, and an unknown stage reads as `done` —
    /// the shell validations. The `dest` field is additive schema
    /// v1: events written before destinations were recorded (and
    /// events whose destination is not known at note time) carry
    /// an empty `dest` and render without one.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the shell overlay_note_event positional contract"
    )]
    pub fn overlay_note_event(
        &self,
        dir: &str,
        kind: &str,
        name: &str,
        bytes: u64,
        result: &str,
        error: &str,
        stage: &str,
    ) {
        self.overlay_note_event_full(dir, kind, name, bytes, result, error, stage, "", "", "");
    }

    /// [`Self::overlay_note_event`] with the event's destination:
    /// the Finder folder a host-to-guest files delivery landed in,
    /// the frontmost application a pasteboard delivery targeted,
    /// or [`HOST_CLIPBOARD_DEST`] for guest-to-host events.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the shell overlay_note_event positional contract"
    )]
    pub fn overlay_note_event_dest(
        &self,
        dir: &str,
        kind: &str,
        name: &str,
        bytes: u64,
        result: &str,
        error: &str,
        stage: &str,
        dest: &str,
    ) {
        self.overlay_note_event_full(dir, kind, name, bytes, result, error, stage, dest, "", "");
    }

    /// [`Self::overlay_note_event_dest`] with the transfer method
    /// and pixel dimensions: `method` names how the payload reached
    /// the pasteboard (`drag` for a host drop onto the guest window,
    /// `copy` for a clipboard capture in either direction, `typing`
    /// for queued host typing; the legacy `drop` spelling normalizes
    /// to `drag`, anything else — including the empty default of the
    /// wrappers above — records an empty method the panel renders
    /// without a chip, exactly like journal lines written before
    /// methods existed). `dim` is the `"<width>x<height>"` of an
    /// image payload when its PNG header was readable, empty
    /// otherwise. Both fields are additive schema v1: older helpers
    /// ignore them, and the snapshot embeds ring lines verbatim, so
    /// pre-method lines round-trip untouched.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the shell overlay_note_event positional contract"
    )]
    pub fn overlay_note_event_full(
        &self,
        dir: &str,
        kind: &str,
        name: &str,
        bytes: u64,
        result: &str,
        error: &str,
        stage: &str,
        dest: &str,
        method: &str,
        dim: &str,
    ) {
        if !matches!(dir, "h2g" | "g2h") || !matches!(kind, "text" | "files" | "image") {
            return;
        }
        let result = if result == "ok" { "ok" } else { "failed" };
        let stage = match stage {
            "started" | "progress" | "done" => stage,
            _ => "done",
        };
        let method = normalize_method(method);
        let line = format!(
            "{{\"ts\":{},\"dir\":\"{dir}\",\"kind\":\"{kind}\",\"name\":\"{}\",\"bytes\":{bytes},\"result\":\"{result}\",\"error\":\"{}\",\"stage\":\"{stage}\",\"dest\":\"{}\",\"method\":\"{method}\",\"dim\":\"{}\"}}\n",
            epoch_secs(),
            json_escape(name),
            json_escape(error),
            json_escape(dest),
            json_escape(dim),
        );
        let events_file = self.state_path("overlay-events.jsonl");
        let append = (|| -> std::io::Result<()> {
            use std::io::Write as _;
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&events_file)?;
            file.write_all(line.as_bytes())
        })();
        if append.is_err() {
            return;
        }
        // Ring bound: keep only the last `OVERLAY_EVENTS_MAX` lines.
        let Ok(contents) = fs::read_to_string(&events_file) else {
            return;
        };
        let lines: Vec<&str> = contents.lines().collect();
        let keep = &lines[lines.len().saturating_sub(OVERLAY_EVENTS_MAX)..];
        let mut trimmed = String::new();
        for kept in keep {
            trimmed.push_str(kept);
            trimmed.push('\n');
        }
        let tmp = tmp_path(&events_file);
        if fs::write(&tmp, trimmed).is_ok() && fs::rename(&tmp, &events_file).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    /// Records the in-flight transfer (the shell
    /// `overlay_transfer_set`): `bytes_done` is the current file's
    /// downloaded count (0 at set time), `total` its expected size
    /// (0 when unknown). Uploads keep `bytes` at 0 throughout.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the shell overlay_transfer_set positional contract"
    )]
    pub(super) fn overlay_transfer_set(
        &mut self,
        dir: &str,
        kind: &str,
        name: &str,
        index: u64,
        count: u64,
        bytes_done: u64,
        total: u64,
    ) {
        self.transfer = Some(OverlayTransfer {
            dir: dir.to_owned(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            index,
            count,
            bytes: bytes_done,
            total,
        });
    }

    /// Updates the in-flight transfer's downloaded byte count (the
    /// shell poll loop's `overlay_transfer_bytes` stat assignment).
    pub(super) fn overlay_transfer_set_bytes(&mut self, bytes: u64) {
        if let Some(transfer) = &mut self.transfer {
            transfer.bytes = bytes;
        }
    }

    /// Clears the in-flight transfer (the shell
    /// `overlay_transfer_clear`); the next snapshot reads `null`.
    pub(super) fn overlay_transfer_clear(&mut self) {
        self.transfer = None;
    }

    /// True (and consumes the action file) when the overlay helper
    /// asked to cancel the in-flight transfer (the shell
    /// `overlay_take_cancel`): polled by the transfer loops on
    /// their ~250 ms cadence, so a cancel lands mid-transfer, not
    /// at tick end.
    pub(super) fn overlay_take_cancel(&self) -> bool {
        let action = self.state_path("overlay-action.txt");
        if !action.exists() {
            return false;
        }
        let token = read_state_text(&action);
        let _ = fs::remove_file(&action);
        token == "cancel"
    }

    /// Publishes the overlay state snapshot (schema v1) atomically:
    /// one line to a temp file, renamed over `overlay-state.json`.
    /// Called once per tick after all clipboard work, and on the
    /// ~250 ms transfer poll cadence while a transfer runs. The
    /// embedded `transfer` is the in-flight object or `null` when
    /// idle.
    pub fn overlay_write_state(&self) {
        let lp_status_json = if !self.lp_status.is_empty()
            && self.lp_status.bytes().all(|byte| byte.is_ascii_digit())
        {
            self.lp_status.clone()
        } else {
            String::new()
        };
        let bit = |on: bool| u32::from(on);
        // The journal embeds in the snapshot rather than the
        // helper reading the ring file itself: one atomic snapshot
        // the helper already polls, at ~10 KiB worst case (50
        // short event lines) rewritten per tick — trivial next to
        // the state file's other fields, and no second file can
        // tear against it.
        let mut events_json = String::new();
        if let Ok(contents) = fs::read_to_string(self.state_path("overlay-events.jsonl")) {
            let lines: Vec<&str> = contents.lines().filter(|line| !line.is_empty()).collect();
            for line in &lines[lines.len().saturating_sub(OVERLAY_EVENTS_MAX)..] {
                if !events_json.is_empty() {
                    events_json.push(',');
                }
                events_json.push_str(line);
            }
        }
        let transfer_json = match &self.transfer {
            Some(transfer) => format!(
                "{{\"dir\":\"{}\",\"kind\":\"{}\",\"name\":\"{}\",\"index\":{},\"count\":{},\"bytes\":{},\"total\":{}}}",
                json_escape(&transfer.dir),
                json_escape(&transfer.kind),
                json_escape(&transfer.name),
                transfer.index,
                transfer.count,
                transfer.bytes,
                transfer.total,
            ),
            None => String::from("null"),
        };
        let line = format!(
            "{{\"v\":1,\"ts\":{},\"agent_pid\":{},\"lp_status\":\"{lp_status_json}\",\"clip_enabled\":{},\"clip_direction\":\"{}\",\"clip_text\":{},\"clip_files\":{},\"clip_images\":{},\"share_mounted\":{},\"last_error\":\"{}\",\"counters\":{{\"guest_files_uploaded\":{},\"guest_files_failed\":{},\"typed_files_applied\":{},\"typed_files_failed\":{},\"typed_image_applied\":{},\"typed_image_failed\":{}}},\"transfer\":{transfer_json},\"events\":[{events_json}]}}\n",
            epoch_secs(),
            std::process::id(),
            bit(self.policy.enabled),
            json_escape(&self.policy.direction),
            bit(self.policy.text),
            bit(self.policy.files),
            bit(self.policy.images),
            bit(self
                .mount_backend
                .is_mounted(&self.state_path("mount-node")),),
            json_escape(&self.overlay_last_error),
            self.counter_sum("guest_files_uploaded"),
            self.counter_sum("guest_files_failed"),
            self.counter_sum("typed_files_applied"),
            self.counter_sum("typed_files_failed"),
            self.counter_sum("typed_image_applied"),
            self.counter_sum("typed_image_failed"),
        );
        let state_file = self.state_path("overlay-state.json");
        let tmp = tmp_path(&state_file);
        if fs::write(&tmp, line).is_ok() && fs::rename(&tmp, &state_file).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    /// Consumes the overlay helper's action token file, if present
    /// (read-and-remove; outside a transfer every token is discarded,
    /// as in the shell tick-end consume).
    pub fn overlay_consume_action(&self) {
        let _ = fs::remove_file(self.state_path("overlay-action.txt"));
    }

    /// Creates `overlay.conf` with the helper defaults when (and
    /// only when) it does not exist yet, published by hardlink so an
    /// existing user config always wins the race. Best effort.
    pub fn overlay_ensure_conf(&self) {
        let conf_file = self.state_path("overlay.conf");
        if conf_file.exists() {
            return;
        }
        const CONF: &str = "\
# Reims overlay panel configuration. overlayd re-reads this
# file automatically when it changes; invalid values fall
# back to the defaults shown here.
# position: top-right | top-left | bottom-right | bottom-left
position=top-right
# Seconds after a finished transfer before the panel hides
# itself; 0 = never autohide.
autohide_secs=6
# 1 = clicks pass through the panel background; the action
# buttons (Open ReimsShare/Cancel/Hide) stay clickable.
clickthrough=0
# 1 = show the panel when overlayd starts; 0 = start hidden
# and only appear on transfers or new clipboard events.
show_on_start=1
";
        let tmp = tmp_path(&conf_file);
        if fs::write(&tmp, CONF).is_ok() {
            let _ = fs::hard_link(&tmp, &conf_file);
            let _ = fs::remove_file(&tmp);
        }
    }

    /// The journal destination for a pasteboard delivery: the
    /// frontmost application's bundle id (its localized name when
    /// no bundle id is reported), empty when neither is known —
    /// the event then renders without a destination, like events
    /// written before destinations were recorded.
    pub(super) fn pasteboard_dest(&self) -> String {
        match self.pasteboard.frontmost() {
            Ok(Some(app)) if !app.bundle_id.is_empty() => app.bundle_id,
            Ok(Some(app)) if !app.name.is_empty() => app.name,
            _ => String::new(),
        }
    }
}

/// Normalizes a wire method spelling for the journal line: the
/// legacy `drop` alias reads as `drag`, the three canonical
/// spellings pass through, and anything else (including empty)
/// records the empty method — the panel then renders no chip, like
/// lines written before methods existed.
fn normalize_method(method: &str) -> &'static str {
    match method.trim() {
        "drag" | "drop" => "drag",
        "copy" => "copy",
        "typing" => "typing",
        _ => "",
    }
}

/// The journal method for a host-to-guest typed payload: the
/// poster's wire spelling normalized, empty when the meta named
/// none (older bridge/studio) — those events render without a
/// method chip.
pub(super) fn meta_method(meta: &ClipboardMetaWire) -> &'static str {
    normalize_method(meta.method.as_deref().unwrap_or(""))
}

/// The `"<width>x<height>"` of a PNG from its IHDR header, empty
/// when the bytes are not a PNG with a readable header. The
/// journal's `dim` field: clipboard images are PNG in this system,
/// and a dropped `.png` file carries the same header.
pub(super) fn png_dimensions(bytes: &[u8]) -> String {
    if bytes.len() < 24 || bytes[..8] != crate::PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return String::new();
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return String::new();
    }
    format!("{width}x{height}")
}

/// [`png_dimensions`] over the first 24 bytes of a file (empty
/// when the file cannot be opened — a missing staging copy must
/// never fail the transfer it merely annotates).
pub(super) fn png_dimensions_of_file(path: &Path) -> String {
    use std::io::Read as _;
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let mut header = [0_u8; 24];
    let mut filled = 0;
    while filled < header.len() {
        match file.read(&mut header[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(count) => filled += count,
        }
    }
    png_dimensions(&header[..filled])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakePasteboard;

    fn test_agent(dir: &Path) -> Agent {
        Agent::new(
            AgentConfig::new("127.0.0.1:9", "secret", dir.to_path_buf()),
            Box::new(FakePasteboard::new()),
        )
    }

    #[test]
    fn overlay_events_carry_method_and_dim_and_legacy_lines_round_trip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        // A pre-method journal line, exactly as an older agent wrote
        // it (dest present, no method/dim keys at all).
        fs::write(
            dir.path().join("overlay-events.jsonl"),
            "{\"ts\":1700000000,\"dir\":\"h2g\",\"kind\":\"files\",\"name\":\"old.txt\",\"bytes\":3,\"result\":\"ok\",\"error\":\"\",\"stage\":\"done\",\"dest\":\"/Users/me/Downloads\"}\n",
        )
        .expect("legacy ring");
        agent.overlay_note_event_full(
            "h2g",
            "files",
            "dropped.png",
            68,
            "ok",
            "",
            "done",
            "/Users/me/Desktop",
            "drop",
            "1x1",
        );
        agent.overlay_note_event_full("h2g", "text", "", 5, "ok", "", "done", "", "typing", "");
        agent.overlay_note_event_full(
            "g2h",
            "files",
            "copied.txt",
            4,
            "ok",
            "",
            "done",
            HOST_CLIPBOARD_DEST,
            "copy",
            "",
        );
        agent.overlay_note_event_full(
            "h2g",
            "files",
            "mystery.txt",
            1,
            "ok",
            "",
            "done",
            "",
            "teleport",
            "",
        );
        agent.overlay_write_state();
        let raw =
            fs::read_to_string(dir.path().join("overlay-state.json")).expect("state snapshot");
        let state: serde_json::Value = serde_json::from_str(&raw).expect("state parses");
        let embedded = state["events"].as_array().expect("events array");
        assert_eq!(embedded.len(), 5);
        // The legacy line survives the snapshot verbatim: dest kept,
        // and no method/dim keys appear out of thin air (the panel
        // renders such events without a chip).
        assert_eq!(embedded[0]["name"], "old.txt");
        assert_eq!(embedded[0]["dest"], "/Users/me/Downloads");
        assert!(embedded[0].get("method").is_none(), "{embedded:?}");
        assert!(embedded[0].get("dim").is_none(), "{embedded:?}");
        // The legacy `drop` spelling normalizes to `drag`.
        assert_eq!(embedded[1]["method"], "drag");
        assert_eq!(embedded[1]["dim"], "1x1");
        assert_eq!(embedded[2]["method"], "typing");
        assert_eq!(embedded[3]["method"], "copy");
        // An unrecognized spelling records the empty method.
        assert_eq!(embedded[4]["method"], "");
    }

    #[test]
    fn png_dimensions_read_the_ihdr_header_only() {
        // SAMPLE_PNG_1X1 is a real 1x1 PNG.
        assert_eq!(png_dimensions(&crate::SAMPLE_PNG_1X1), "1x1");
        assert_eq!(png_dimensions(b"not a png at all........"), "");
        assert_eq!(png_dimensions(&crate::SAMPLE_PNG_1X1[..12]), "");
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("shot.png");
        fs::write(&path, crate::SAMPLE_PNG_1X1).expect("png file");
        assert_eq!(png_dimensions_of_file(&path), "1x1");
        assert_eq!(png_dimensions_of_file(&dir.path().join("missing.png")), "");
    }

    #[test]
    fn meta_method_normalizes_wire_spellings() {
        let meta = |method: Option<&str>| ClipboardMetaWire {
            kind: String::from("files"),
            id: 1,
            text: None,
            files: Vec::new(),
            size: None,
            mime: None,
            method: method.map(str::to_owned),
        };
        assert_eq!(meta_method(&meta(Some("drag"))), "drag");
        assert_eq!(meta_method(&meta(Some("drop"))), "drag");
        assert_eq!(meta_method(&meta(Some("copy"))), "copy");
        assert_eq!(meta_method(&meta(Some("typing"))), "typing");
        assert_eq!(meta_method(&meta(Some("teleport"))), "");
        assert_eq!(meta_method(&meta(None)), "");
    }
}
