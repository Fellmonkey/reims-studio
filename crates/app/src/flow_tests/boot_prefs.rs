//! Boot-time restoration of the saved launcher-update preferences: the
//! channel the updater follows and the autoupdate kill-switch must come
//! back from `ui_settings.toml`, not from their defaults.

use crate::test_support::boot_with_root;
use crate::ui::{self, UiPrefs};
use crate::update_check::UpdateChannel;

#[test]
fn boot_restores_the_saved_update_channel_and_autoupdate() {
    let directory = tempfile::tempdir().expect("temp dir");
    let prefs = UiPrefs {
        update_channel: UpdateChannel::Alpha,
        autoupdate: false,
        ..UiPrefs::default()
    };
    ui::save_ui_prefs(directory.path(), &prefs).expect("save prefs");

    let studio = boot_with_root(directory.path());
    assert_eq!(studio.update.channel, UpdateChannel::Alpha);
    assert!(!studio.update.autoupdate);
}
