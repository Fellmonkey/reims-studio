//! Small VM helpers split out of `vm.rs` to keep its production line count
//! within budget.

use iced::Task;

use crate::{Message, Studio};

/// Applies host-side CPU tuning to the freshly started QEMU process: safe
/// affinity (P-cores when there is headroom, P+E otherwise), EcoQoS opt-out
/// and memory priority 5. Runs off the UI thread; failures land in the log.
pub(super) fn vm_tuning_task(studio: &Studio) -> Task<Message> {
    let vcpus = studio.form.vcpus.trim().parse::<usize>().unwrap_or(1);
    let locale = studio.locale.active;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let Some(pid) = reims_platform::find_qemu_pid() else {
                    return Err(crate::i18n::Translator::new(locale).format("act-qemu-not-found"));
                };
                reims_platform::tune_qemu_process(pid, vcpus).map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|error| Err(format!("tuning task failed: {error}")))
        },
        Message::VmTuningDone,
    )
}
