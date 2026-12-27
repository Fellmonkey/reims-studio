//! The pasteboard change gate: one cached `changeCount` in the agent so
//! an unchanged clipboard costs no probe and no capture. Guest RAM is
//! scarce: with a 16 MiB image on the pasteboard the old per-tick
//! probe/capture copied it several times a second, forever, even when
//! nothing had changed.
//!
//! The count is the pasteboard's own change counter (`changeCount` of
//! `NSPasteboard` on macOS, bumped by every write in any process), so a
//! copy made by another application is still detected. A tick whose
//! count equals the last handled one is skipped, except when a
//! guest-upload retry record's backoff has expired: that retry must run
//! even though the clipboard bytes did not change.

use std::fs;
use std::path::Path;

use crate::Pasteboard;

/// The retry records whose deadline re-opens the gate.
const RETRY_FILES: [&str; 2] = ["clipboard-guest-image.retry", "clipboard-guest-files.retry"];

/// The cheap kind flags of the last handled copy, replayed on a skip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Detection {
    /// The pasteboard held file paths.
    pub(super) has_files: bool,
}

/// The cached change count of the last handled pasteboard copy.
#[derive(Debug, Default)]
pub(super) struct ChangeGate {
    last: Option<i64>,
    /// The policy kind switches (files, image) the cached detection ran
    /// under: a policy change must re-run the sync on the same copy.
    allowed: (bool, bool),
    /// The last handled detection, replayed while the gate is shut.
    detection: Detection,
    /// The retry deadline already granted an attempt: a new failure
    /// writes a later deadline, which re-opens the gate exactly once.
    retry_granted: Option<u64>,
}

impl ChangeGate {
    /// `Some(cached has_files)` when this tick may skip the typed sync,
    /// `None` when it must run: a different pasteboard count, a policy
    /// kind change, or an upload-retry deadline not yet granted. A
    /// failed count query opens the gate without caching (the probe's
    /// own failure path decides). With every upload kind forbidden the
    /// gate still caches the change count and the file detection: the
    /// text path needs the file flag to keep copied file paths off the
    /// wire, and unchanged ticks replay the cached flag with no probe.
    pub(super) fn open(
        &mut self,
        pasteboard: &dyn Pasteboard,
        state_dir: &Path,
        policy: &super::config::ClipPolicy,
    ) -> Option<bool> {
        let allowed = (
            policy.guest_upload_allowed("files"),
            policy.guest_upload_allowed("image"),
        );
        let Ok(count) = pasteboard.change_count() else {
            return None;
        };
        let due = due_retry(state_dir);
        let retry =
            (allowed.0 || allowed.1) && due.is_some_and(|due| self.retry_granted != Some(due));
        if self.last == Some(count) && self.allowed == allowed && !retry {
            return Some(self.detection.has_files);
        }
        self.last = Some(count);
        self.allowed = allowed;
        if retry {
            self.retry_granted = due;
        }
        None
    }

    /// Stores this probe's detection and returns its `has_files` flag
    /// (the caller's `clip_has_files`).
    pub(super) fn record(&mut self, has_files: bool) -> bool {
        self.detection = Detection { has_files };
        has_files
    }

    /// Forgets the handled count so the next tick syncs again (a failed
    /// probe must not pin the gate shut).
    pub(super) fn invalidate(&mut self) {
        self.last = None;
    }
}

/// The latest retry deadline that has passed (or 0 for an unparsable
/// record: retrying once is cheaper than never retrying). `None` while
/// every record is still in its backoff or no record exists.
fn due_retry(state_dir: &Path) -> Option<u64> {
    let now = super::epoch_secs();
    RETRY_FILES
        .iter()
        .filter_map(|name| {
            let contents = fs::read_to_string(state_dir.join(name)).ok()?;
            match super::parse_retry_record(&contents).1 {
                Some(until) if now >= until => Some(until),
                Some(_) => None,
                None => Some(0),
            }
        })
        .max()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::config::ClipPolicy;
    use super::ChangeGate;
    use crate::agent::{Agent, AgentConfig};
    use crate::{
        FakePasteboard, Pasteboard, PasteboardError, PasteboardSnapshot, Probe, SAMPLE_PNG_1X1,
        SnapshotFlavor,
    };

    /// Bytes the agent copied out of the pasteboard: `probe` reports the
    /// image lengths it materializes on macOS, and the image getters
    /// return real byte vectors.
    #[derive(Default)]
    struct Copies {
        bytes: AtomicUsize,
        captures: AtomicUsize,
    }

    impl Copies {
        fn add(&self, bytes: usize) {
            self.bytes.fetch_add(bytes, Ordering::Relaxed);
        }

        fn captured(&self, bytes: Option<&Vec<u8>>) {
            self.captures.fetch_add(1, Ordering::Relaxed);
            self.add(bytes.map_or(0, Vec::len));
        }

        fn bytes(&self) -> usize {
            self.bytes.load(Ordering::Relaxed)
        }

        fn captures(&self) -> usize {
            self.captures.load(Ordering::Relaxed)
        }

        fn reset(&self) {
            self.bytes.store(0, Ordering::Relaxed);
            self.captures.store(0, Ordering::Relaxed);
        }
    }

    /// Counts every byte the agent copies out of the pasteboard.
    struct CountingPasteboard {
        inner: Arc<FakePasteboard>,
        copies: Arc<Copies>,
    }

    impl Pasteboard for CountingPasteboard {
        fn backend_name(&self) -> &'static str {
            self.inner.backend_name()
        }

        fn probe(&self) -> Result<Probe, PasteboardError> {
            let probe = self.inner.probe()?;
            // On macOS each image length costs a full `dataForType:`
            // copy; the fake reports them for free, so counting them is
            // the honest stand-in for that cost.
            self.copies.add(probe.image_png_len + probe.image_tiff_len);
            Ok(probe)
        }

        fn probe_detection(&self) -> Result<Probe, PasteboardError> {
            self.inner.probe_detection()
        }

        fn change_count(&self) -> Result<i64, PasteboardError> {
            self.inner.change_count()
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
            let bytes = self.inner.image_png()?;
            self.copies.captured(bytes.as_ref());
            Ok(bytes)
        }

        fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
            let bytes = self.inner.image_tiff()?;
            self.copies.captured(bytes.as_ref());
            Ok(bytes)
        }

        fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
            self.inner.write_image_png(png)
        }

        fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
            self.inner.snapshot_flavors()
        }

        fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
            self.inner.restore_flavors(flavors)
        }

        fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
            self.inner.frontmost_bundle_id()
        }
    }

    fn agent(dir: &Path, fake: &Arc<FakePasteboard>, copies: &Arc<Copies>) -> Agent {
        Agent::new(
            AgentConfig::new("127.0.0.1:9", "secret", dir.to_path_buf()),
            Box::new(CountingPasteboard {
                inner: Arc::clone(fake),
                copies: Arc::clone(copies),
            }),
        )
    }

    /// A signature-valid image of `len` bytes: the fake only gates on
    /// the PNG signature, and the copy/checksum cost scales with len.
    fn image_of(len: usize) -> Vec<u8> {
        let mut png = SAMPLE_PNG_1X1.to_vec();
        png.resize(len, 0);
        png
    }

    fn policy(files: bool, images: bool) -> ClipPolicy {
        ClipPolicy {
            files,
            images,
            ..ClipPolicy::default()
        }
    }

    #[tokio::test]
    async fn unchanged_clipboard_copies_nothing_and_a_new_copy_captures_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fake = Arc::new(FakePasteboard::new());
        let copies = Arc::new(Copies::default());
        let mut agent = agent(dir.path(), &fake, &copies);
        fake.user_copy_image_png(&image_of(1 << 20));

        // The first detection tick after the copy captures it once.
        agent.sync_guest_typed().await;
        assert_eq!(copies.captures(), 1, "the new copy was captured");
        copies.reset();

        // Ten more ticks with the same changeCount: no probe, no
        // capture, no copied byte.
        for _ in 0..10 {
            agent.sync_guest_typed().await;
        }
        assert_eq!(
            copies.bytes(),
            0,
            "an unchanged clipboard is never re-copied"
        );
        assert_eq!(copies.captures(), 0);

        // Re-copying (even the same bytes) bumps changeCount: captured
        // exactly once.
        fake.user_copy_image_png(&image_of(1 << 20));
        agent.sync_guest_typed().await;
        assert_eq!(
            copies.captures(),
            1,
            "a changed count captures exactly once"
        );
    }

    #[tokio::test]
    async fn retry_deadline_reopens_the_gate() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fake = Arc::new(FakePasteboard::new());
        let copies = Arc::new(Copies::default());
        let mut agent = agent(dir.path(), &fake, &copies);
        fake.user_copy_image_png(&image_of(4096));
        agent.sync_guest_typed().await;
        assert_eq!(copies.captures(), 1);
        copies.reset();

        // A failed upload wrote a retry record with a future deadline:
        // the next tick stays closed.
        assert!(dir.path().join("clipboard-guest-image.retry").exists());
        agent.sync_guest_typed().await;
        assert_eq!(copies.captures(), 0, "backoff keeps the gate shut");

        // Expire the record: the unchanged clipboard is retried once
        // instead of being abandoned forever.
        std::fs::write(
            dir.path().join("clipboard-guest-image.retry"),
            String::from("sig 0"),
        )
        .expect("expire retry");
        agent.sync_guest_typed().await;
        assert_eq!(copies.captures(), 1, "the due retry re-captures once");
    }

    /// A/B measurement (run with `--nocapture`): copied bytes over ten
    /// ticks of an unchanged 1 MiB clipboard image. Before the gate each
    /// tick re-copied the image in probe plus capture; after it, zero.
    #[tokio::test]
    async fn measure_copied_bytes_per_ten_ticks() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fake = Arc::new(FakePasteboard::new());
        let copies = Arc::new(Copies::default());
        let mut agent = agent(dir.path(), &fake, &copies);
        fake.user_copy_image_png(&image_of(1 << 20));
        agent.sync_guest_typed().await;
        copies.reset();
        for _ in 0..10 {
            agent.sync_guest_typed().await;
        }
        println!(
            "unchanged 1 MiB image: copied {} bytes over 10 ticks ({} captures)",
            copies.bytes(),
            copies.captures()
        );
    }

    /// The gate itself, without an agent: same count replays the cached
    /// detection, a new count opens once, a policy switch or a changed
    /// retry deadline opens it again.
    #[test]
    fn gate_replays_or_opens_on_change_policy_and_retry() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fake = FakePasteboard::new();
        let mut gate = ChangeGate::default();
        let both = policy(true, true);
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            None,
            "first tick syncs"
        );
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            Some(false),
            "same count replays the (empty) detection"
        );
        assert!(gate.record(true), "record returns the flag");
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            Some(true),
            "the skip replays the file flag"
        );
        fake.user_copy_text("next");
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            None,
            "a new copy opens it"
        );
        assert_eq!(
            gate.open(&fake, dir.path(), &policy(true, false)),
            None,
            "a policy kind switch opens it"
        );
        assert_eq!(
            gate.open(&fake, dir.path(), &policy(false, false)),
            None,
            "a policy switch to text-only still detects files once"
        );
        assert!(gate.record(true));
        assert_eq!(
            gate.open(&fake, dir.path(), &policy(false, false)),
            Some(true),
            "text-only unchanged ticks replay the cached file flag without probing"
        );
        assert_eq!(
            gate.open(&fake, dir.path(), &policy(false, true)),
            None,
            "re-enabling image uploads re-runs the detection"
        );
        gate.invalidate();
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            None,
            "invalidate re-opens it"
        );

        // A due retry deadline opens the gate once; a later deadline (a
        // fresh failure) opens it again.
        std::fs::write(
            dir.path().join("clipboard-guest-image.retry"),
            String::from("sig 0"),
        )
        .expect("retry record");
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            None,
            "a due retry opens it"
        );
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            Some(true),
            "the same deadline is granted once"
        );
        std::fs::write(
            dir.path().join("clipboard-guest-image.retry"),
            String::from("sig 1"),
        )
        .expect("retry record");
        assert_eq!(
            gate.open(&fake, dir.path(), &both),
            None,
            "a new deadline opens it"
        );
    }

    /// The regression the agent-loop integration tests caught: a skipped
    /// tick must still report the pasteboard's file kind (the outcome and
    /// the overlay read `clip_has_files`), without re-reading flavours.
    #[tokio::test]
    async fn skipped_tick_replays_the_files_detection() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fake = Arc::new(FakePasteboard::new());
        let copies = Arc::new(Copies::default());
        let mut agent = agent(dir.path(), &fake, &copies);
        fake.user_copy_files_filenames(&[String::from("/tmp/a.txt")]);
        agent.sync_guest_typed().await;
        assert!(agent.clip_has_files(), "the copy was detected");
        copies.reset();
        for _ in 0..3 {
            agent.sync_guest_typed().await;
            assert!(agent.clip_has_files(), "a skipped tick still reports files");
        }
        assert_eq!(
            copies.bytes(),
            0,
            "the skip replayed the flag, not the data"
        );
    }
}
