//! Group routing: one representative message per moved group reaches
//! its handler through [`on_shell`].

use super::on_shell;
use crate::test_support::test_studio;
use crate::{Message, SetupStep, Stage};

#[test]
fn log_messages_reach_the_logs_group() {
    let (_root, mut studio) = test_studio();
    let generation = studio.logs_ui.tail_generation;
    let _ = on_shell(&mut studio, Message::LogRefresh);
    assert_eq!(studio.logs_ui.tail_generation, generation.wrapping_add(1));
    assert!(studio.logs_ui.tail_in_flight);
}

#[test]
fn window_messages_reach_the_window_group() {
    let (_root, mut studio) = test_studio();
    studio.tray.autostart_app = false;
    let _ = on_shell(
        &mut studio,
        Message::AutostartFinished {
            enabled: true,
            result: Ok(()),
        },
    );
    assert!(studio.tray.autostart_app);
}

#[test]
fn tray_messages_reach_the_tray_group() {
    let (_root, mut studio) = test_studio();
    studio.preview.busy = true;
    let _ = on_shell(&mut studio, Message::TrayScreenshotFinished(Ok(())));
    assert!(!studio.preview.busy);
    assert_eq!(
        studio.status.resolve(&studio.locale.translator),
        studio.locale.tr("act-tray-screenshot-copied")
    );
}

#[test]
fn setup_messages_reach_the_setup_group() {
    let (_root, mut studio) = test_studio();
    studio.stage = Stage::Dashboard;
    let _ = on_shell(&mut studio, Message::RerunSetup);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));
}
