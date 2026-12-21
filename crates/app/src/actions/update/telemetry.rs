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
                Err(error) => {
                    studio.push_log(studio.locale.tr_error("act-host-tuning-failed-log", error))
                }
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
            // A busy QMP socket is a skipped frame, not a capture failure:
            // a suspend/resume connection owns it and the preview retries on
            // its next cadence. Painting an error for it would report a
            // healthy VM as broken during every suspend.
            if error != crate::qmp::QmpBusy::MESSAGE {
                studio.preview.error = Some(error);
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::on_telemetry;
    use crate::qmp::QmpBusy;
    use crate::{Message, test_support::test_studio};

    /// A QMP socket owned by a suspend/resume connection is a silently
    /// skipped frame: the busy flag clears for the next cadence, but no
    /// error is painted.
    #[test]
    fn a_busy_qmp_socket_is_a_silent_preview_skip() {
        let (_root, mut studio) = test_studio();
        studio.preview.busy = true;
        studio.preview.error = None;
        let _task = on_telemetry(
            &mut studio,
            Message::ScreenCaptured(Err(QmpBusy.to_string())),
        );
        assert!(!studio.preview.busy);
        assert!(
            studio.preview.error.is_none(),
            "busy is a skip, not an error"
        );
    }

    /// Every other capture failure stays visible on the preview.
    #[test]
    fn a_real_capture_error_is_kept() {
        let (_root, mut studio) = test_studio();
        studio.preview.busy = true;
        let _task = on_telemetry(
            &mut studio,
            Message::ScreenCaptured(Err(String::from("no QMP"))),
        );
        assert!(!studio.preview.busy);
        assert_eq!(studio.preview.error.as_deref(), Some("no QMP"));
    }
}
