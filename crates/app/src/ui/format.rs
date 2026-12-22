//! Pure formatting of reports and states, testable without a renderer.
//!
//! The screens ask this module for the text and tone of a state instead of
//! matching on that state themselves, so the same wording cannot drift between
//! the dashboard, the wizard and the settings screen.

use reims_platform::PreflightReport;

use crate::GuestAgentState;
use crate::InstallerState;
use crate::i18n::Translator;
use crate::ui::element::Ui;
use crate::ui::theme::Tone;
use crate::ui::widgets;

/// Dashboard verdict and its tone; blockers outrank warnings.
pub(crate) fn verdict(report: Option<&PreflightReport>, tr: &Translator) -> (String, Tone) {
    let Some(report) = report else {
        return (tr.format("verdict-not-run"), Tone::Warning);
    };
    let (blockers, warnings, _) = report.counts();
    if blockers > 0 {
        (
            tr.format_count(
                "verdict-blockers",
                u64::try_from(blockers).unwrap_or(u64::MAX),
            ),
            Tone::Error,
        )
    } else if warnings > 0 {
        (
            tr.format_count(
                "verdict-ready-warnings",
                u64::try_from(warnings).unwrap_or(u64::MAX),
            ),
            Tone::Warning,
        )
    } else {
        (tr.format("verdict-ready"), Tone::Success)
    }
}

/// A human-readable size; the single formatter stays [`reims_core::units::size`].
pub(crate) fn bytes(bytes: u64) -> String {
    reims_core::units::size(bytes)
}

/// Badge text and tone for the installer state, in the dashboard wording.
pub(crate) fn badge_for(installer: &InstallerState, tr: &Translator) -> (String, Tone) {
    match installer {
        InstallerState::Ready => (tr.format("install-badge-attached"), Tone::Success),
        InstallerState::Failed(error) => (
            tr.format_args(
                "installer-badge-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.clone()),
                )])),
            ),
            Tone::Error,
        ),
        InstallerState::Downloading(message) => (message.clone(), Tone::Warning),
        InstallerState::Idle => (tr.format("installer-badge-idle"), Tone::Warning),
    }
}

/// Badge text and tone for the guest agent's currency, or `None` when the
/// agent is current or unknown — a healthy agent earns no badge, so the
/// absence itself is the success signal (and a reinstall clears the badge
/// by making the next report `Current`, never by a manual reset).
pub(crate) fn guest_agent_badge(
    state: &GuestAgentState,
    expected_version: &str,
    tr: &Translator,
) -> Option<(String, Tone)> {
    match state {
        GuestAgentState::Outdated { reported } => Some((
            tr.format_args(
                "dash-agent-outdated",
                Some(&crate::i18n::make_args([
                    ("reported", crate::i18n::owned_arg(reported.clone())),
                    (
                        "expected",
                        crate::i18n::owned_arg(expected_version.trim().to_owned()),
                    ),
                ])),
            ),
            Tone::Warning,
        )),
        GuestAgentState::Legacy => Some((tr.format("dash-agent-legacy"), Tone::Warning)),
        GuestAgentState::Current | GuestAgentState::Unknown => None,
    }
}

/// Renders an optional slot, keeping the layout when it is absent.
pub(crate) fn maybe<'a>(element: Option<Ui<'a>>) -> Ui<'a> {
    element.unwrap_or_else(widgets::placeholder)
}

/// Base URL of the guest bridge portal: `http://<host>:<port>`, with the
/// host default port when the port field is empty. A half-typed (or blanked)
/// port must never render `http://10.0.2.2:` or a broken curl command.
pub(crate) fn bridge_base_url(host: &str, port: &str) -> String {
    let port = port.trim();
    let port = if port.is_empty() {
        crate::constants::DEFAULT_BRIDGE_PORT
    } else {
        port
    };
    format!("http://{host}:{port}")
}

/// [`crate::diagnostics::redact_text`] memoized for the last input: the
/// redaction engine makes about ten passes over the text, and the UI asks
/// for the same copy payload on every frame. The output is keyed by the
/// exact text and root list, so a changed input recomputes.
pub(crate) fn memoized_redaction(raw: &str, roots: &[String]) -> String {
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(String, Vec<String>, String)>> =
            const { std::cell::RefCell::new(None) };
    }
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((cached_raw, cached_roots, redacted)) = cache.as_ref()
            && cached_raw == raw
            && cached_roots == roots
        {
            return redacted.clone();
        }
        let redacted = crate::diagnostics::summary_for_clipboard(raw, roots);
        *cache = Some((raw.to_owned(), roots.to_vec(), redacted.clone()));
        redacted
    })
}

#[cfg(test)]
mod tests {
    use super::bytes;
    use crate::GuestAgentState;
    use crate::InstallerState;
    use crate::ui::element::Ui;
    use crate::ui::format::badge_for;
    use crate::ui::format::guest_agent_badge;
    use crate::ui::format::maybe;
    use crate::ui::format::verdict;
    use crate::ui::theme::Tone;
    use reims_platform::Level;
    use reims_platform::PreflightReport;
    use reims_platform::{Finding, GpuSelection};

    fn report(levels: &[Level]) -> PreflightReport {
        PreflightReport {
            findings: levels
                .iter()
                .enumerate()
                .map(|(index, level)| Finding {
                    code: "test",
                    level: *level,
                    variant: "",
                    params: Vec::new(),
                    message: format!("finding {index}"),
                })
                .collect(),
            disable_video_decode: false,
            allow_wgpu: true,
            gpu_selection: GpuSelection::Default,
        }
    }

    #[test]
    fn blockers_outrank_warnings_and_success_needs_a_clean_report() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(verdict(None, &tr).0, "checks not run");
        assert_eq!(
            verdict(Some(&report(&[])), &tr),
            (String::from("host ready"), Tone::Success)
        );
        assert_eq!(
            verdict(Some(&report(&[Level::Ok, Level::Warning])), &tr),
            (String::from("host ready with 1 warning"), Tone::Warning)
        );
        assert_eq!(
            verdict(Some(&report(&[Level::Warning, Level::Blocker])), &tr),
            (String::from("host has 1 blocker"), Tone::Error)
        );
    }

    #[test]
    fn bytes_delegates_to_the_shared_size_formatter() {
        assert_eq!(bytes(1023), reims_core::units::size(1023));
        assert_eq!(bytes(1024 * 1024), "1 MiB");
        assert_eq!(bytes(0), "0 B");
    }

    /// An empty port field falls back to the default port instead of
    /// rendering a bare `host:` (which broke the bootstrap curl command).
    #[test]
    fn bridge_base_url_falls_back_to_the_default_port() {
        use crate::ui::format::bridge_base_url;
        let default = crate::constants::DEFAULT_BRIDGE_PORT;
        assert_eq!(
            bridge_base_url("10.0.2.2", ""),
            format!("http://10.0.2.2:{default}")
        );
        assert_eq!(
            bridge_base_url("10.0.2.2", "   "),
            format!("http://10.0.2.2:{default}")
        );
        assert_eq!(
            bridge_base_url("10.0.2.2", "18080"),
            "http://10.0.2.2:18080"
        );
        assert_eq!(
            bridge_base_url("127.0.0.1", " 8080 "),
            "http://127.0.0.1:8080"
        );
    }

    /// The redaction memo serves the same payload for the same input and
    /// recomputes when the text changes.
    #[test]
    fn repeated_redaction_of_the_same_text_is_memoized() {
        use crate::ui::format::memoized_redaction;
        let roots = vec![String::from("C:\\Users\\alice")];
        let raw = String::from("root C:\\Users\\alice\\vm token=supersecret");
        let first = memoized_redaction(&raw, &roots);
        assert!(first.contains("<path>"), "{first}");
        assert!(!first.contains("supersecret"), "{first}");
        assert_eq!(memoized_redaction(&raw, &roots), first);
        let changed = memoized_redaction(&format!("{raw} port=9090"), &roots);
        assert_ne!(changed, first);
        assert!(changed.contains("port=9090"), "{changed}");
    }

    #[test]
    fn every_installer_state_has_a_badge() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(
            badge_for(&InstallerState::Ready, &tr),
            (String::from("Installer attached"), Tone::Success)
        );
        assert_eq!(
            badge_for(&InstallerState::Idle, &tr),
            (String::from("Installer not prepared"), Tone::Warning)
        );
        assert_eq!(
            badge_for(&InstallerState::Downloading(String::from("Fetching")), &tr),
            (String::from("Fetching"), Tone::Warning)
        );
        assert_eq!(
            badge_for(&InstallerState::Failed(String::from("bad image")), &tr),
            (String::from("Installer: bad image"), Tone::Error)
        );
    }

    #[test]
    fn guest_agent_badge_names_both_versions_only_when_outdated() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(
            guest_agent_badge(
                &GuestAgentState::Outdated {
                    reported: String::from("0.5.1")
                },
                "0.5.2",
                &tr
            ),
            Some((
                String::from("Guest agent outdated: guest reports 0.5.1, launcher has 0.5.2"),
                Tone::Warning
            ))
        );
        assert_eq!(
            guest_agent_badge(&GuestAgentState::Legacy, "0.5.2", &tr),
            Some((
                String::from("Guest agent is the legacy shell build"),
                Tone::Warning
            ))
        );
        // Current and Unknown render no badge at all.
        assert_eq!(
            guest_agent_badge(&GuestAgentState::Current, "0.5.2", &tr),
            None
        );
        assert_eq!(
            guest_agent_badge(&GuestAgentState::Unknown, "0.5.2", &tr),
            None
        );
    }

    #[test]
    fn maybe_keeps_an_empty_slot() {
        let _: Ui<'_> = maybe(None);
        let _: Ui<'_> = maybe(Some(crate::ui::widgets::placeholder()));
    }
}
