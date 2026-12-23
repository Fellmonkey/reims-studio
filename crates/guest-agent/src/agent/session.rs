//! Bridge-session identity: keeping the id-scoped markers honest when the
//! bridge restarts.
//!
//! Bridge payload ids restart at 1 with every bridge session (the host
//! resets its own guards on a new session too), while the guest's markers
//! live on disk across restarts. The policy header's additive `epoch` key
//! names the bridge instance, so a change is the one signal that tells the
//! agent "every id you recorded belongs to a dead id space". Split out of
//! `typed.rs` for the workspace source-files line cap.

use super::typed::write_marker;
use super::*;

impl Agent {
    /// Adopts the bridge session epoch served in the policy header.
    /// Payload ids restart at 1 with every bridge session, so when the
    /// epoch changes every id-scoped marker from the previous session is
    /// meaningless: it is removed and the longpoll restarts from 0, so the
    /// new session's payload 1 is delivered instead of being skipped as an
    /// old id. A first sight of an epoch (no marker yet) adopts without
    /// clearing: the markers then belong to the same still-running
    /// session, only the agent was upgraded.
    pub(super) fn adopt_bridge_epoch(&mut self, epoch: Option<u64>) {
        let Some(epoch) = epoch else {
            return;
        };
        if self.bridge_epoch == epoch {
            return;
        }
        self.bridge_epoch = epoch;
        let marker = self.state_path(clip_echo::BRIDGE_EPOCH_STATE);
        let stored = read_number_file(&marker, 0);
        if stored == epoch {
            return;
        }
        if stored != 0 {
            self.clear_id_scoped_markers();
        }
        write_marker(marker, epoch.to_string());
    }

    /// Drops every marker keyed by a bridge payload id: they can only
    /// describe the previous bridge session, whose id space is gone.
    /// Content-keyed markers (the image echo hash, pasteboard signatures)
    /// survive, because the same content deserves the same answer.
    fn clear_id_scoped_markers(&mut self) {
        for name in [
            "clipboard-host-last-id",
            "clipboard-host-cancelled",
            "clipboard-host-retry",
            clip_echo::SENT_STATE,
        ] {
            let _ = fs::remove_file(self.state_path(name));
        }
        // Restart the longpoll from the beginning: the next poll then
        // delivers the new session's current payload at once instead of
        // waiting for it to pass the old session's position.
        self.lp_since = 0;
        self.lp_meta = None;
    }
}
