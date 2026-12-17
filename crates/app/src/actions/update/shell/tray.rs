//! GitHub star and tray screenshot actions.

use iced::Task;

use super::super::persist_github_star_prefs;
use crate::ui::theme::Notice;
use crate::{Message, Studio, open_url};

/// Stars the project: records the starred state and persists it (the
/// click itself is the action, so the state stands even if the browser
/// fails to open), starts the popup's exit when it is showing, then
/// opens the repository through the one sanctioned opener.
pub(super) fn on_star_on_github(studio: &mut Studio) -> Task<Message> {
    studio.github_star.starred = true;
    studio.github_star.begin_exit(std::time::Instant::now());
    persist_github_star_prefs(studio);
    let url = crate::ui::github_star::GITHUB_REPOSITORY_URL;
    match open_url(url) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr_args(
                "act-opened-doc",
                &crate::i18n::make_args([("url", crate::i18n::str_arg(url))]),
            ));
        }
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_error("act-browser-failed", error));
        }
    }
    Task::none()
}

/// Tray Screenshot: capture the guest screen over QMP on a worker and
/// publish it as a host clipboard image. The shared `preview.busy`
/// capture guard keeps a second screendump (preview or tray) from
/// racing the first; staleness is rechecked here so a queued click
/// after the VM stopped does nothing.
pub(super) fn on_tray_screenshot(studio: &mut Studio) -> Task<Message> {
    if !crate::tray::screenshot_enabled(studio) {
        return Task::none();
    }
    let Ok(port) = studio.form.qmp_port.trim().parse::<u16>() else {
        studio.status = Notice::error(studio.locale.tr_error(
            "act-tray-screenshot-failed",
            format!("invalid QMP port {}", studio.form.qmp_port),
        ));
        return Task::none();
    };
    studio.preview.busy = true;
    let socket = crate::vm_qmp_socket(studio);
    let target = studio.portable_root.join("tray-shot.ppm");
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let (width, height, pixels) =
                    crate::screen::capture_pixels(Some(&socket), port, &target)?;
                let image = image::RgbaImage::from_raw(width, height, pixels)
                    .ok_or_else(|| String::from("captured frame has unexpected size"))?;
                let mut png = Vec::new();
                image::DynamicImage::ImageRgba8(image)
                    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .map_err(|error| format!("cannot encode the screenshot PNG: {error}"))?;
                if reims_platform::write_clipboard_png(&png) {
                    Ok(())
                } else {
                    Err(String::from("host clipboard write failed"))
                }
            })
            .await
            .unwrap_or_else(|error| Err(format!("screenshot task failed: {error}")))
        },
        Message::TrayScreenshotFinished,
    )
}

/// A tray screenshot run finished: release the capture guard and
/// report through the usual status/log channel.
pub(super) fn on_tray_screenshot_finished(
    studio: &mut Studio,
    result: Result<(), String>,
) -> Task<Message> {
    studio.preview.busy = false;
    match result {
        Ok(()) => {
            let text = studio.locale.tr("act-tray-screenshot-copied");
            studio.status = Notice::success(text.clone());
            studio.push_log(text);
        }
        Err(error) => {
            let text = studio.locale.tr_error("act-tray-screenshot-failed", error);
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
        }
    }
    Task::none()
}
