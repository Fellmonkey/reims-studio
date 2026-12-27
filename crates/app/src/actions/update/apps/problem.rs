//! Mapping app job failures to localized notices, toasts and inline banners.

use reims_guest_bridge::AppErrorCode;
use serde_json::Value;

use crate::apps_registry;
use crate::state::AppFailure;
use crate::ui::theme::{Notice, NoticeArg, NoticeText, Tone};
use crate::{Kind, Studio};

/// A mapped app failure: guest error code, localized notice and the banner
/// key/text shown in the Apps page.
#[derive(Debug, Clone)]
pub(crate) struct AppProblem {
    pub(super) code: String,
    pub(super) notice: NoticeText,
    pub(super) banner_key: &'static str,
    pub(super) banner_text: NoticeText,
}

impl AppProblem {
    pub(super) fn localized(&self, tr: &crate::i18n::Translator) -> String {
        self.notice.resolve(tr)
    }

    pub(super) fn banner_localized(&self, tr: &crate::i18n::Translator) -> String {
        self.banner_text.resolve(tr)
    }

    pub(super) fn local_failed(code: &str, key: &'static str, detail: String) -> Self {
        let notice = if key == "apps-error-failed" {
            NoticeText::key_args(key, [("error", NoticeArg::text(detail))])
        } else {
            NoticeText::key(key)
        };
        Self {
            code: code.to_owned(),
            notice: notice.clone(),
            banner_key: key,
            banner_text: notice,
        }
    }

    pub(super) fn from_stage(error: &crate::apps_registry::StageError) -> Self {
        let key = error.key();
        let notice = if key == "apps-error-failed" {
            NoticeText::key_args(key, [("error", NoticeArg::text(error.detail().to_owned()))])
        } else {
            NoticeText::key(key)
        };
        Self {
            code: match error {
                crate::apps_registry::StageError::Unsupported(_) => String::from("Unsupported"),
                crate::apps_registry::StageError::TooLarge(_) => String::from("TooLarge"),
                crate::apps_registry::StageError::Busy(_) => String::from("Busy"),
                crate::apps_registry::StageError::InvalidFile(_) => String::from("InvalidPath"),
                crate::apps_registry::StageError::Io(_) => String::from("Failed"),
            },
            notice: notice.clone(),
            banner_key: key,
            banner_text: notice,
        }
    }

    pub(super) fn from_client(error: &crate::bridge::apps::AppsClientError) -> Self {
        use crate::bridge::apps::AppsClientError;
        match error {
            AppsClientError::Guest {
                code,
                message,
                detail,
            } => {
                let (notice, key) =
                    apps_registry::guest_error_notice(code.as_str(), message, detail.as_ref());
                let helper_off = *code == AppErrorCode::NeedsElevation
                    && detail
                        .as_ref()
                        .and_then(|value| value.get("reason"))
                        .and_then(Value::as_str)
                        .is_some_and(|reason| {
                            matches!(reason, "helper_disabled" | "helper_unavailable")
                        });
                let (banner_key, banner_text) = if helper_off {
                    (
                        "apps-install-pkg-helper-off",
                        NoticeText::key("apps-install-pkg-helper-off"),
                    )
                } else {
                    (key, notice.clone())
                };
                Self {
                    code: code.as_str().to_owned(),
                    notice,
                    banner_key,
                    banner_text,
                }
            }
            AppsClientError::InvalidArgs(reason) => {
                Self::local_failed("Failed", "apps-error-failed", reason.clone())
            }
            AppsClientError::Busy => Self::local_failed("Busy", "apps-error-busy", String::new()),
            AppsClientError::Unsupported(_) => Self {
                code: String::from("Unsupported"),
                notice: NoticeText::key("apps-error-unsupported"),
                banner_key: "apps-error-unsupported",
                banner_text: NoticeText::key("apps-error-unsupported"),
            },
            AppsClientError::Timeout | AppsClientError::UnknownJob => {
                Self::local_failed("Timeout", "apps-error-timeout", String::new())
            }
        }
    }
}

/// Reports one app failure in the status line, log, toast and inline banner
/// (and the tile error when the app is known).
pub(crate) fn report_problem(
    studio: &mut Studio,
    vm: &str,
    problem: &AppProblem,
    tile: Option<(String, String)>,
    toast: bool,
) {
    let localized = problem.localized(&studio.locale.translator);
    let banner_text = problem.banner_localized(&studio.locale.translator);
    studio.status = Notice::localized(Tone::Error, problem.notice.clone());
    studio.push_log(format!("apps: {vm}: {localized}"));
    if toast {
        studio
            .toasts
            .push_notice(problem.notice.clone(), None, Kind::Error);
    }
    studio.apps.last_error_key = Some(problem.banner_key);
    studio.apps.last_error_text = Some(banner_text);
    if let Some((bundle, name)) = tile
        && !bundle.is_empty()
    {
        studio.apps.failed = Some(AppFailure {
            bundle,
            name,
            code: problem.code.clone(),
            message: localized,
        });
    }
}

/// Reports a failed `list_apps` refresh; without existing data the list
/// flips to `Failed` so the gate card explains the unreachable guest agent.
pub(super) fn report_refresh_error(studio: &mut Studio, vm: &str, problem: &AppProblem) {
    let localized = problem.localized(&studio.locale.translator);
    let notice = NoticeText::key_args(
        "apps-refresh-failed",
        [("error", NoticeArg::text(localized.clone()))],
    );
    let banner_text = notice.resolve(&studio.locale.translator);
    studio.status = Notice::localized(Tone::Error, notice.clone());
    studio.toasts.push_notice(notice, None, Kind::Error);
    studio.push_log(format!("apps: {vm}: {localized}"));
    studio.apps.last_error_key = Some("apps-refresh-failed");
    studio.apps.last_error_text = Some(banner_text);
    if matches!(
        studio.apps.list,
        crate::state::Load::Idle | crate::state::Load::Loading { .. }
    ) {
        studio.apps.list = crate::state::Load::Failed(localized);
    }
}

/// Builds a success notice + toast with one named text argument.
pub(crate) fn announce_key(
    studio: &mut Studio,
    vm: &str,
    key: &'static str,
    arg_name: &'static str,
    value: String,
    tone: Tone,
    kind: Kind,
) {
    let notice = NoticeText::key_args(key, [(arg_name, NoticeArg::text(value.clone()))]);
    let line = notice.resolve(&studio.locale.translator);
    studio.status = Notice::localized(tone, notice.clone());
    studio.toasts.push_notice(notice, None, kind);
    studio.push_log(format!("apps: {vm}: {line}"));
}

/// Clears the active job slot when `token` owns it.
pub(crate) fn clear_active_job(studio: &mut crate::state::AppsUiState, token: u64) {
    if studio
        .active_job
        .as_ref()
        .is_some_and(|job| job.id == token)
    {
        studio.active_job = None;
        studio.pending_install_name = None;
    }
}
