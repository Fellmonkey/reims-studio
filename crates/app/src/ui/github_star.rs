//! GitHub-star affordances: the persistent header star button and the
//! occasional floating popup card.
//!
//! The header star ([`persistent_button`]) sits in the shell header on
//! every post-setup page while the project is unstarred: outline star +
//! "Star on GitHub". Once the user clicks through, the header keeps no
//! chip at all and the About page's project card carries the "Starred"
//! state instead. The popup is
//! a bottom-corner card over the Dashboard only (the same `Layer`
//! pattern as the floating update card), shown after the session's
//! first successful VM start when [`star_popup_eligible`] allows it.
//!
//! Motion: presence is a 0→1 progress in [`crate::state::GithubStarUiState`],
//! advanced by the gated animation tick (250 ms in, 180 ms out, the
//! toast store's strong ease-out curve) and rendered as a 24 px
//! slide along the entry edge. No opacity fade: the toast module
//! documents that fading under tiny-skia's damage tracking leaves
//! text dim, so the card only travels. There is no reduced-motion
//! setting in this codebase to honor; the short, rare slide is the
//! gentler variant.

use iced::advanced::Widget as _;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::animation;
use shadcn_iced::prelude::Icon;
use shadcn_iced::primitive::layer::{self, Layer};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{toast, tokens};
use crate::update_check::UpdateState;
use crate::{Message, Stage, Studio};

/// The project repository the star affordances open.
pub(crate) const GITHUB_REPOSITORY_URL: &str = "https://github.com/Fellmonkey/reims-studio";

/// Minimum seconds between two star-popup shows.
pub(crate) const STAR_POPUP_COOLDOWN_SECS: u64 = 7 * 24 * 60 * 60;

/// Slide distance of the popup at progress 0, in pixels.
const TRAVEL_PX: f32 = 24.0;

/// Extra bottom clearance when the floating update card occupies the
/// same corner, so the star popup stacks above it instead of on it.
const UPDATE_CARD_CLEARANCE_PX: f32 = 360.0;

/// Current Unix time in seconds (0 before the epoch, unreachable here).
pub(crate) fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Whether the floating popup may show now: never once starred, never
/// before this session's milestone (a successful VM start), and never
/// inside the cooldown since the popup last showed. A `dismissed`
/// stamp of 0 means it never showed; a stamp in the future (clock
/// skew) counts as inside the cooldown.
pub(crate) fn star_popup_eligible(
    starred: bool,
    dismissed_unix: u64,
    now_unix: u64,
    milestone_seen: bool,
) -> bool {
    !starred
        && milestone_seen
        && (dismissed_unix == 0
            || now_unix.saturating_sub(dismissed_unix) >= STAR_POPUP_COOLDOWN_SECS)
}

/// The strong ease-out curve the toast store uses, applied to the
/// popup's presence progress.
fn eased(progress: f32) -> f32 {
    animation::cubic_bezier(0.22, 1.0, 0.36, 1.0, progress.clamp(0.0, 1.0))
}

/// Bottom-edge slide offset for a presence progress: the full travel
/// while hidden, zero once shown (and back out along the same path).
fn slide_offset_px(progress: f32) -> f32 {
    (1.0 - eased(progress)) * TRAVEL_PX
}

/// What a star surface shows for the current state: the action while
/// unstarred, the done mark once starred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StarAffordance {
    /// Not starred yet: offer the action.
    Action,
    /// Already starred: show the done state.
    Done,
}

impl StarAffordance {
    /// The affordance for the persisted starred flag.
    pub(crate) fn for_state(starred: bool) -> Self {
        if starred { Self::Done } else { Self::Action }
    }

    /// Fluent key of the affordance's label.
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Action => "github-star",
            Self::Done => "github-starred",
        }
    }
}

/// The persistent header star button, while the project is unstarred.
/// Starred returns `None`: the header keeps no chip on any page, and the
/// About page shows the state instead.
pub(crate) fn persistent_button<'a>(studio: &Studio) -> Option<Ui<'a>> {
    let affordance = StarAffordance::for_state(studio.github_star.starred);
    match affordance {
        StarAffordance::Done => None,
        StarAffordance::Action => Some(t::secondary_icon(
            studio.locale.tr(affordance.label_key()),
            "star",
            Some(Message::StarOnGithub),
        )),
    }
}

/// Layers the popup card in the bottom corner over the Dashboard
/// while it is showing. On any other page, while hidden, or while a
/// blocking confirmation/modal is up, the base is returned untouched
/// (the card reappears when the dialog closes; its presence state is
/// unaffected).
pub(crate) fn overlay<'a>(base: Ui<'a>, studio: &Studio, theme: &Theme) -> Ui<'a> {
    let blocked = studio.form.modal.is_some()
        || studio.vm.vm_confirm.is_some()
        || studio.snapshots.confirm.is_some()
        || studio.snapshots.resize_open
        || studio.snapshots.start_confirm_installer;
    if studio.stage != Stage::Dashboard || blocked || !studio.github_star.is_showing() {
        return base;
    }
    let offset = slide_offset_px(studio.github_star.progress);
    let clearance = if matches!(studio.update.state, UpdateState::Idle) {
        0.0
    } else {
        UPDATE_CARD_CLEARANCE_PX
    };
    let edge = tokens::TOAST_EDGE_PADDING;
    Layer::new(base, popup_card(studio, theme), true)
        .backdrop(None)
        .modal(false)
        .animation(layer::Animation::None)
        .align_x(if studio.locale.rtl() {
            iced::alignment::Horizontal::Left
        } else {
            iced::alignment::Horizontal::Right
        })
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(iced::Padding {
            top: edge,
            bottom: edge + offset + clearance,
            left: edge,
            right: edge,
        })
        .into()
}

/// The floating card: star icon and title, one body line, the star
/// action, "Later" and a close cross that both dismiss.
fn popup_card<'a>(studio: &Studio, theme: &Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let glyph: Ui<'a> = Icon::from_name("star")
        .map(|icon| icon.sized(16)._boxed())
        .unwrap_or_else(|| text("★").size(16.0)._boxed());
    let mut header_items: Vec<Ui<'a>> = vec![
        glyph,
        text(tr.tr("github-star-title")).size(15.0)._boxed(),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Shrink)
            ._boxed(),
        t::icon_action(
            "x",
            tr.tr("github-star-dismiss"),
            Some(Message::DismissGithubStarPopup),
        ),
    ];
    if tr.rtl() {
        header_items.reverse();
    }
    let mut actions: Vec<Ui<'a>> = vec![
        t::primary(tr.tr("github-star"), Message::StarOnGithub),
        t::secondary(tr.tr("github-star-later"), Message::DismissGithubStarPopup),
    ];
    if tr.rtl() {
        actions.reverse();
    }
    let body: Ui<'a> = column![
        row(header_items)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
        t::body(theme, tr.tr("github-star-body")),
        row(actions).spacing(tokens::GAP_SM).wrap(),
    ]
    .spacing(tokens::GAP_MD)
    ._boxed();
    container(body)
        .padding(tokens::FLOATING_CARD_PADDING)
        .width(Length::Fill.max(tokens::FLOATING_CARD_W))
        .style(toast::surface)
        ._boxed()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use reims_core::prelude::VmConfig;

    use crate::state::GithubStarPhase;
    use crate::ui::github_star::{
        STAR_POPUP_COOLDOWN_SECS, StarAffordance, eased, persistent_button, slide_offset_px,
        star_popup_eligible,
    };

    #[test]
    fn header_button_is_gone_once_starred() {
        use crate::test_support::boot_with_root;

        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        assert_eq!(
            StarAffordance::for_state(studio.github_star.starred),
            StarAffordance::Action
        );
        assert!(persistent_button(&studio).is_some());
        studio.github_star.starred = true;
        assert_eq!(
            StarAffordance::for_state(studio.github_star.starred),
            StarAffordance::Done
        );
        assert!(
            persistent_button(&studio).is_none(),
            "a starred project must leave no chip in the header"
        );
    }

    #[test]
    fn affordance_labels_switch_from_action_to_done() {
        assert_eq!(StarAffordance::for_state(false).label_key(), "github-star");
        assert_eq!(
            StarAffordance::for_state(true).label_key(),
            "github-starred"
        );
    }

    #[test]
    fn eligibility_matrix_starred_milestone_cooldown() {
        let now = 1_700_000_000;
        // Happy path: unstarred, milestone seen, never shown.
        assert!(star_popup_eligible(false, 0, now, true));
        // Starred suppresses forever, milestone or not.
        assert!(!star_popup_eligible(true, 0, now, true));
        assert!(!star_popup_eligible(true, 0, now, false));
        // No milestone yet this session: never.
        assert!(!star_popup_eligible(false, 0, now, false));
        // Inside the cooldown: never.
        assert!(!star_popup_eligible(false, now - 3600, now, true));
        assert!(!star_popup_eligible(
            false,
            now - STAR_POPUP_COOLDOWN_SECS + 1,
            now,
            true
        ));
        // Exactly at the cooldown boundary: eligible again.
        assert!(star_popup_eligible(
            false,
            now - STAR_POPUP_COOLDOWN_SECS,
            now,
            true
        ));
        assert!(star_popup_eligible(false, now - 30 * 86_400, now, true));
        // A future stamp (clock skew) stays suppressed, never wraps.
        assert!(!star_popup_eligible(false, now + 3600, now, true));
    }

    #[test]
    fn slide_offset_travels_full_distance_and_eases_monotonically() {
        assert_eq!(slide_offset_px(0.0), 24.0);
        assert_eq!(slide_offset_px(1.0), 0.0);
        let mut previous = slide_offset_px(0.0);
        for step in 1_u8..=20 {
            let offset = slide_offset_px(f32::from(step) / 20.0);
            assert!(offset < previous, "offset must shrink as progress grows");
            assert!((0.0..=24.0).contains(&offset));
            previous = offset;
        }
        // Out-of-range progress clamps instead of overshooting.
        assert_eq!(slide_offset_px(-1.0), 24.0);
        assert_eq!(slide_offset_px(2.0), 0.0);
        assert!(eased(0.0).abs() < f32::EPSILON);
        assert!((eased(1.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn presence_machine_enters_settles_and_exits_from_current_progress() {
        use crate::state::GithubStarUiState;

        let start = Instant::now();
        let mut state = GithubStarUiState::new(false, 0);
        assert!(!state.is_showing() && !state.needs_animation());

        state.begin_show(start);
        assert_eq!(state.phase, GithubStarPhase::Entering);
        assert!(state.needs_animation());

        // Half the entrance duration: halfway in, still entering. The
        // ease-out curve means most travel happens early, but the
        // stored progress itself is linear time.
        let midway = start + Duration::from_millis(125);
        state.advance(midway);
        assert_eq!(state.phase, GithubStarPhase::Entering);
        assert!((state.progress - 0.5).abs() < 0.02, "{}", state.progress);

        // Dismissing mid-entrance retargets from here, not from 1.
        state.begin_exit(midway);
        assert_eq!(state.phase, GithubStarPhase::Exiting);
        assert!((state.progress - 0.5).abs() < 0.02);

        // The 180 ms exit from halfway takes ~90 ms to reach hidden.
        state.advance(midway + Duration::from_millis(95));
        assert_eq!(state.phase, GithubStarPhase::Hidden);
        assert_eq!(state.progress, 0.0);
        assert!(!state.needs_animation());

        // A full cycle settles in Visible and stops wanting ticks.
        let mut state = GithubStarUiState::new(false, 0);
        state.begin_show(start);
        state.advance(start + Duration::from_millis(300));
        assert_eq!(state.phase, GithubStarPhase::Visible);
        assert_eq!(state.progress, 1.0);
        assert!(!state.needs_animation());
        state.begin_exit(start + Duration::from_millis(300));
        state.advance(start + Duration::from_millis(300 + 200));
        assert_eq!(state.phase, GithubStarPhase::Hidden);
    }

    #[test]
    fn first_successful_vm_start_shows_popup_unless_suppressed() {
        use crate::test_support::boot_with_root;
        use crate::{Message, update};

        // Eligible: the start records the milestone, shows the popup
        // and stamps the persisted cooldown.
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        assert_eq!(studio.github_star.phase, GithubStarPhase::Hidden);
        let config = VmConfig::new(studio.vm_name.clone());
        let _ = update(&mut studio, Message::VmStarted(Ok(config)));
        assert!(studio.github_star.milestone_seen);
        assert_eq!(studio.github_star.phase, GithubStarPhase::Entering);
        assert!(studio.github_star.popup_dismissed_unix > 0);
        let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
            .expect("prefs saved");
        assert!(raw.contains("star_popup_dismissed_unix ="), "{raw}");
        assert!(!raw.contains("github_starred = true"), "{raw}");

        // Dismissing starts the exit and refreshes the stamp; a second
        // successful start in the same session cannot re-show it.
        let _ = update(&mut studio, Message::DismissGithubStarPopup);
        assert_eq!(studio.github_star.phase, GithubStarPhase::Exiting);
        let config = VmConfig::new(studio.vm_name.clone());
        let _ = update(&mut studio, Message::VmStarted(Ok(config)));
        assert!(matches!(
            studio.github_star.phase,
            GithubStarPhase::Exiting | GithubStarPhase::Hidden
        ));

        // Already starred: milestone recorded, popup never shows.
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.github_star.starred = true;
        let config = VmConfig::new(studio.vm_name.clone());
        let _ = update(&mut studio, Message::VmStarted(Ok(config)));
        assert!(studio.github_star.milestone_seen);
        assert_eq!(studio.github_star.phase, GithubStarPhase::Hidden);

        // Inside the cooldown: popup stays hidden.
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.github_star.popup_dismissed_unix = crate::ui::github_star::now_unix() - 3600;
        let config = VmConfig::new(studio.vm_name.clone());
        let _ = update(&mut studio, Message::VmStarted(Ok(config)));
        assert_eq!(studio.github_star.phase, GithubStarPhase::Hidden);
    }
}
