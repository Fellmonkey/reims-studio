//! Cached telemetry: host samples and read-only screen captures.

use iced::Task;

use crate::{Message, Studio};

/// Cached telemetry: host samples and read-only screen captures.
pub(super) fn on_telemetry(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::MetricsFetched(metrics) => {
            studio.metrics.busy = false;
            studio.metrics.host = Some(metrics);
            Task::none()
        }
        Message::VmMetricsFetched(metrics) => {
            studio.metrics.vm_busy = false;
            studio.metrics.vm = metrics;
            Task::none()
        }
        Message::VmTuningDone(result) => {
            match result {
                Ok(text) => studio.push_log(&text),
                Err(error) => studio.push_log(studio.locale.tr_args(
                    "act-host-tuning-failed-log",
                    &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                )),
            }
            Task::none()
        }
        Message::ScreenCaptured(Ok(frame)) => {
            studio.preview.busy = false;
            studio.preview.error = None;
            if frame.blank {
                studio.push_log(studio.locale.tr("act-screen-blank-log"));
            } else {
                studio.preview.frame = Some(frame);
            }
            Task::none()
        }
        Message::ScreenCaptured(Err(error)) => {
            studio.preview.busy = false;
            studio.preview.error = Some(error);
            Task::none()
        }
        _ => Task::none(),
    }
}
