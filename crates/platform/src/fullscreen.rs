//! Pure fullscreen geometry and saved-state decisions for guest windows.
//!
//! Everything here is platform-free (ports of the Reims-Go host's
//! `fullscreen.go` rules): the borderless-fullscreen fact check, the
//! exit fallback rectangle, monitor selection for a window rectangle,
//! minimised-placement adjustment, and the saved-state enter/exit
//! decisions. `guest_window` applies them; this module is unit-tested
//! on every host without a desktop.
/// A window rectangle in virtual-screen coordinates (mirrors the Win32
/// `RECT` layout; on Linux/X11 it is derived from `GetGeometry`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WindowRect {
    /// Left edge.
    pub left: i32,
    /// Top edge.
    pub top: i32,
    /// Right edge (exclusive, like Win32).
    pub right: i32,
    /// Bottom edge (exclusive, like Win32).
    pub bottom: i32,
}

impl WindowRect {
    /// Horizontal span (`right - left`, saturating at 0 for degenerate
    /// rectangles).
    pub fn width(&self) -> i32 {
        self.right.saturating_sub(self.left).max(0)
    }

    /// Vertical span (`bottom - top`, saturating at 0 for degenerate
    /// rectangles).
    pub fn height(&self) -> i32 {
        self.bottom.saturating_sub(self.top).max(0)
    }
}

/// Span of a rectangle side as a positive pixel count: `end - start`,
/// `None` for a reversed, zero or overflowing span. Shared by the
/// Windows guest-window geometry reads; compiled under `test`
/// everywhere so the table is pinned on Linux CI too.
#[cfg(any(windows, test))]
pub(crate) fn positive_span(start: i32, end: i32) -> Option<u32> {
    let span = end.checked_sub(start)?;
    u32::try_from(span).ok().filter(|value| *value > 0)
}

/// Why a fullscreen toggle could not be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FullscreenError {
    /// The platform/session cannot manipulate other clients' windows
    /// (Wayland-native sessions, platforms without an implementation).
    Unsupported,
    /// The handle names no live window.
    NoWindow,
    /// The platform calls failed; carries a short English reason.
    Failed(String),
}

impl std::fmt::Display for FullscreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => {
                write!(f, "fullscreen is not supported on this platform/session")
            }
            Self::NoWindow => write!(f, "no guest window"),
            Self::Failed(reason) => write!(f, "fullscreen toggle failed: {reason}"),
        }
    }
}

impl std::error::Error for FullscreenError {}

/// `WS_CAPTION`: the style bit a borderless-fullscreen window must not carry.
#[cfg(any(windows, test))]
pub(crate) const WS_CAPTION: u32 = 0x00C0_0000;
/// `WS_THICKFRAME`: the resizable-frame bit a borderless-fullscreen window
/// must not carry.
#[cfg(any(windows, test))]
pub(crate) const WS_THICKFRAME: u32 = 0x0004_0000;

/// Style bits stripped when entering fullscreen (the Go host's
/// `windowFrameStyles` set: caption, thick frame, minimise/maximise boxes
/// and the system menu). Compiled under `test` too so the exact
/// mask is pinned on every host.
#[cfg(any(windows, test))]
pub(crate) const WINDOW_FRAME_STYLES: u32 =
    WS_CAPTION | WS_THICKFRAME | 0x0002_0000 | 0x0001_0000 | 0x0008_0000;

/// Extended style bits stripped when entering fullscreen (the Go host's
/// `windowFrameExStyles` set: modal frame and the three edge styles).
#[cfg(any(windows, test))]
pub(crate) const WINDOW_FRAME_EX_STYLES: u32 =
    0x0000_0001 | 0x0000_0100 | 0x0000_0200 | 0x0002_0000;

/// `WS_EX_TOOLWINDOW`: tool windows keep workspace-relative placement
/// coordinates when minimised (the Go `minimizedWindowRect` exception).
#[cfg(any(windows, test))]
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;

/// Whether `rect` covering `monitor_rect` with no caption/thickframe style
/// bits reads as borderless fullscreen. Pure port of the Go host's
/// `isBorderlessFullscreenRect` (2 px tolerance per side): the caller
/// passes the already-extracted `GWL_STYLE` mask, so this is testable
/// without a desktop. Oversized rectangles count (an engine may place the
/// window slightly past the monitor edges); a shortfall past the
/// tolerance on any side does not.
#[cfg(any(windows, test))]
pub(crate) fn is_borderless_fullscreen_rect(
    style_bits: u32,
    rect: WindowRect,
    monitor_rect: WindowRect,
) -> bool {
    const TOLERANCE: i32 = 2;
    style_bits & (WS_CAPTION | WS_THICKFRAME) == 0
        && rect.left <= monitor_rect.left.saturating_add(TOLERANCE)
        && rect.top <= monitor_rect.top.saturating_add(TOLERANCE)
        && rect.right >= monitor_rect.right.saturating_sub(TOLERANCE)
        && rect.bottom >= monitor_rect.bottom.saturating_sub(TOLERANCE)
}

/// The rect used when fullscreen exits without a saved windowed placement:
/// 85% of the work area, centred (the Go host's
/// `computeFallbackWindowRect`, including its 640x480 floor clamped to the
/// work area). A degenerate work area is returned unchanged.
#[cfg(any(windows, test))]
pub(crate) fn fullscreen_fallback_rect(work_area: WindowRect) -> WindowRect {
    let width = work_area.width();
    let height = work_area.height();
    if width <= 0 || height <= 0 {
        return work_area;
    }
    let target_w = (width * 85 / 100).max(640).min(width);
    let target_h = (height * 85 / 100).max(480).min(height);
    let left = work_area.left.saturating_add((width - target_w) / 2);
    let top = work_area.top.saturating_add((height - target_h) / 2);
    WindowRect {
        left,
        top,
        right: left.saturating_add(target_w),
        bottom: top.saturating_add(target_h),
    }
}

/// The stored fullscreen facts the pure save/exit decisions read. The
/// Windows saved-state table keeps the rest (placement halves of the
/// placement struct); only these fields decide what a second enter keeps
/// and whether an exit restores or falls back.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SavedFullscreenState {
    /// Owning process of the window when the state was saved; a recycled
    /// handle value under a new pid must not match.
    pub pid: u32,
    /// `GWL_STYLE` at save time.
    pub style: u32,
    /// `GWL_EXSTYLE` at save time.
    pub ex_style: u32,
    /// Whether the window already read as fullscreen when saved: an exit
    /// against such a state cannot restore a windowed placement (there is
    /// none), so it falls back instead.
    pub was_fullscreen: bool,
    /// Monitor rectangle the fullscreen window was placed on.
    pub fullscreen_rect: WindowRect,
}

/// One window's saved windowed state (the Windows saved table's value),
/// in platform-neutral types: the fullscreen-relevant projection the
/// enter/exit rules read, plus the placement halves a restore writes
/// back. Neutral types keep the projection table-tested on every host,
/// while the Win32 conversion stays at the Windows edge.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SavedWindowState {
    /// Owning process at save time; a recycled handle value under a
    /// new pid must not restore this entry.
    pub pid: u32,
    /// Original `GWL_STYLE` value.
    pub style: u32,
    /// Original `GWL_EXSTYLE` value.
    pub ex_style: u32,
    /// `WINDOWPLACEMENT.flags`.
    pub flags: u32,
    /// `WINDOWPLACEMENT.showCmd`.
    pub show_cmd: u32,
    /// Minimised position (`ptMinPosition`).
    pub min_position: (i32, i32),
    /// Maximised position (`ptMaxPosition`).
    pub max_position: (i32, i32),
    /// Normal (windowed) outer rectangle.
    pub normal_position: WindowRect,
    /// Monitor rectangle the window was placed on when fullscreen
    /// (or borderless) mode was entered.
    pub fullscreen_rect: WindowRect,
    /// Whether the window already read as fullscreen at save time.
    pub was_fullscreen: bool,
}

#[cfg(any(windows, test))]
impl SavedWindowState {
    /// The fullscreen-relevant projection the enter/exit decisions
    /// read (the fields a second enter keeps and an exit restores).
    pub(crate) fn fullscreen_view(&self) -> SavedFullscreenState {
        SavedFullscreenState {
            pid: self.pid,
            style: self.style,
            ex_style: self.ex_style,
            was_fullscreen: self.was_fullscreen,
            fullscreen_rect: self.fullscreen_rect,
        }
    }
}

/// The saved state an enter should keep: an existing entry for the same pid
/// that was gathered while the window was *not* fullscreen is the original
/// windowed state and survives (only its fullscreen rect is refreshed, the
/// Go host's `remember` rule); anything else is replaced by the freshly
/// gathered state.
#[cfg(any(windows, test))]
pub(crate) fn fullscreen_state_on_enter(
    existing: Option<SavedFullscreenState>,
    current: SavedFullscreenState,
) -> SavedFullscreenState {
    match existing {
        Some(kept) if kept.pid == current.pid && !kept.was_fullscreen => SavedFullscreenState {
            fullscreen_rect: current.fullscreen_rect,
            ..kept
        },
        _ => current,
    }
}

/// Whether an exit restores the saved placement: only a state gathered
/// while the window was windowed holds one (ports the Go
/// `hasSaved && !saved.wasFullscreen` branch). No entry — the window was
/// fullscreened outside this process (the engine itself, or a headless
/// CLI) — exits to the fallback rect instead.
#[cfg(any(windows, test))]
pub(crate) fn fullscreen_exit_restores_saved(saved: Option<SavedFullscreenState>) -> bool {
    saved.is_some_and(|state| !state.was_fullscreen)
}

/// The placement rectangle a *minimised* ordinary window reports through
/// `WINDOWPLACEMENT.rcNormalPosition`, converted from workspace-relative
/// to screen coordinates so fullscreen detection can compare it against
/// the monitor rectangle (ports the Go host's `minimizedWindowRect`
/// without its saved-maximised special case). Tool windows keep their
/// rectangle verbatim.
#[cfg(any(windows, test))]
pub(crate) fn minimized_rect_for_detection(
    normal: WindowRect,
    ex_style: u32,
    monitor: WindowRect,
    work: WindowRect,
) -> WindowRect {
    if ex_style & WS_EX_TOOLWINDOW != 0 {
        return normal;
    }
    let dx = work.left.saturating_sub(monitor.left);
    let dy = work.top.saturating_sub(monitor.top);
    WindowRect {
        left: normal.left.saturating_add(dx),
        top: normal.top.saturating_add(dy),
        right: normal.right.saturating_add(dx),
        bottom: normal.bottom.saturating_add(dy),
    }
}

/// Picks the monitor `rect` belongs to: the one containing the rect's
/// centre, else the one with the largest intersection area (a window
/// spanning two monitors), else the nearest by centre distance. Negative
/// origins (a second monitor at `-1920..0`) work throughout. `None` when
/// `monitors` is empty. (The Linux toggle is the production caller.)
#[cfg(any(target_os = "linux", test))]
pub(crate) fn monitor_for_rect(
    rect: WindowRect,
    monitors: &[crate::monitors::MonitorInfo],
) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }
    let center_x = (i64::from(rect.left) + i64::from(rect.right)) / 2;
    let center_y = (i64::from(rect.top) + i64::from(rect.bottom)) / 2;
    let spans: Vec<(i64, i64, i64, i64)> = monitors
        .iter()
        .map(|monitor| {
            let left = i64::from(monitor.x);
            let top = i64::from(monitor.y);
            (
                left,
                top,
                left + i64::from(monitor.width),
                top + i64::from(monitor.height),
            )
        })
        .collect();
    for (index, &(left, top, right, bottom)) in spans.iter().enumerate() {
        if center_x >= left && center_x < right && center_y >= top && center_y < bottom {
            return Some(index);
        }
    }
    let mut best_overlap: Option<(usize, i64)> = None;
    for (index, &(left, top, right, bottom)) in spans.iter().enumerate() {
        let overlap_w = (i64::from(rect.right).min(right) - i64::from(rect.left).max(left)).max(0);
        let overlap_h = (i64::from(rect.bottom).min(bottom) - i64::from(rect.top).max(top)).max(0);
        let area = overlap_w * overlap_h;
        if area > 0 && best_overlap.is_none_or(|(_, best)| area > best) {
            best_overlap = Some((index, area));
        }
    }
    if let Some((index, _)) = best_overlap {
        return Some(index);
    }
    let mut best: Option<(usize, i64)> = None;
    for (index, &(left, top, right, bottom)) in spans.iter().enumerate() {
        let nearest_x = center_x.clamp(left, right);
        let nearest_y = center_y.clamp(top, bottom);
        let dx = center_x - nearest_x;
        let dy = center_y - nearest_y;
        let distance = dx * dx + dy * dy;
        if best.is_none_or(|(_, best_distance)| distance < best_distance) {
            best = Some((index, distance));
        }
    }
    best.map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> super::WindowRect {
        super::WindowRect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// The exact frame-style masks entering fullscreen strips
    /// (pinned on every host now that the consts compile under
    /// `test` everywhere): style = caption | thickframe |
    /// WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU; ex-style =
    /// modal frame + the three edge styles.
    #[test]
    fn window_frame_style_masks_are_pinned() {
        assert_eq!(super::WINDOW_FRAME_STYLES, 0x00CF_0000);
        assert_eq!(super::WINDOW_FRAME_EX_STYLES, 0x0002_0301);
        assert_eq!(
            super::WINDOW_FRAME_STYLES & (0x00C0_0000 | 0x0004_0000),
            0x00C4_0000,
            "caption + thickframe are always in the stripped set"
        );
    }

    /// The borderless-fullscreen fact table (Go `isBorderlessFullscreenRect`):
    /// exact cover, ±2 px tolerance, oversized, shortfalls per side,
    /// caption-only and thickframe-only styles, and a negative-origin
    /// monitor.
    #[test]
    fn borderless_fullscreen_rect_table() {
        let monitor = rect(0, 0, 1920, 1080);
        let caption = 0x00C0_0000;
        let thickframe = 0x0004_0000;
        // Exact cover, no frame bits.
        assert!(super::is_borderless_fullscreen_rect(
            0,
            rect(0, 0, 1920, 1080),
            monitor
        ));
        // Unrelated style bits do not matter.
        assert!(super::is_borderless_fullscreen_rect(
            0x1000_0000 | 0x0008_0000,
            rect(0, 0, 1920, 1080),
            monitor
        ));
        // Within 2 px on every side.
        assert!(super::is_borderless_fullscreen_rect(
            0,
            rect(2, 2, 1918, 1078),
            monitor
        ));
        assert!(super::is_borderless_fullscreen_rect(
            0,
            rect(-2, -2, 1922, 1082),
            monitor
        ));
        // Oversized counts.
        assert!(super::is_borderless_fullscreen_rect(
            0,
            rect(-50, -50, 1970, 1130),
            monitor
        ));
        // A 3 px shortfall on any single side fails.
        for short in [
            rect(3, 0, 1920, 1080),
            rect(0, 3, 1920, 1080),
            rect(0, 0, 1917, 1080),
            rect(0, 0, 1920, 1077),
        ] {
            assert!(
                !super::is_borderless_fullscreen_rect(0, short, monitor),
                "{short:?} must not read as fullscreen"
            );
        }
        // Caption-only and thickframe-only both fail.
        assert!(!super::is_borderless_fullscreen_rect(
            caption,
            rect(0, 0, 1920, 1080),
            monitor
        ));
        assert!(!super::is_borderless_fullscreen_rect(
            thickframe,
            rect(0, 0, 1920, 1080),
            monitor
        ));
        assert!(!super::is_borderless_fullscreen_rect(
            caption | thickframe,
            rect(0, 0, 1920, 1080),
            monitor
        ));
        // Second monitor to the left: negative origin.
        let left_monitor = rect(-1920, 0, 0, 1080);
        assert!(super::is_borderless_fullscreen_rect(
            0,
            rect(-1920, 0, 0, 1080),
            left_monitor
        ));
        assert!(super::is_borderless_fullscreen_rect(
            0,
            rect(-1918, 2, -2, 1078),
            left_monitor
        ));
        // Spilling past the right edge still covers the monitor.
        assert!(super::is_borderless_fullscreen_rect(
            0,
            rect(-1920, 0, 1920, 1080),
            left_monitor
        ));
        // A 3 px shortfall on the left edge of the negative monitor fails.
        assert!(!super::is_borderless_fullscreen_rect(
            0,
            rect(-1917, 0, 0, 1080),
            left_monitor
        ));
    }

    #[test]
    fn positive_span_accepts_only_forward_nonzero_nonoverflowing_spans() {
        // Ordinary and negative-origin rectangles.
        assert_eq!(super::positive_span(0, 1920), Some(1920));
        assert_eq!(super::positive_span(-1920, 0), Some(1920));
        assert_eq!(super::positive_span(-100, 100), Some(200));
        // Zero, reversed and negative spans have no positive width.
        assert_eq!(super::positive_span(10, 10), None);
        assert_eq!(super::positive_span(20, 10), None);
        assert_eq!(super::positive_span(0, -1), None);
        // `i32::MAX - i32::MIN` overflows i32: refused, never wrapped.
        assert_eq!(super::positive_span(i32::MIN, i32::MAX), None);
        // The extreme one-sided span still fits u32.
        assert_eq!(
            super::positive_span(0, i32::MAX),
            Some(u32::try_from(i32::MAX).expect("i32::MAX fits u32"))
        );
    }

    #[test]
    fn fullscreen_fallback_rect_is_centered_85_percent_of_work_area() {
        // 85% of 1920x1080 is 1632x918, centred at (144, 81).
        assert_eq!(
            super::fullscreen_fallback_rect(rect(0, 0, 1920, 1080)),
            rect(144, 81, 1776, 999)
        );
        // A work area offset from the monitor origin (taskbar) centres
        // inside the work area, not the monitor.
        assert_eq!(
            super::fullscreen_fallback_rect(rect(0, 40, 1920, 1080)),
            rect(144, 118, 1776, 1002)
        );
        // Tiny work area: the 640x480 floor clamps to the work area.
        assert_eq!(
            super::fullscreen_fallback_rect(rect(10, 10, 410, 310)),
            rect(10, 10, 410, 310)
        );
        // Degenerate work area passes through unchanged.
        assert_eq!(
            super::fullscreen_fallback_rect(rect(5, 5, 5, 5)),
            rect(5, 5, 5, 5)
        );
    }

    fn monitor(
        name: &str,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> crate::monitors::MonitorInfo {
        crate::monitors::MonitorInfo {
            name: String::from(name),
            width,
            height,
            scale_percent: 100,
            primary: false,
            x,
            y,
            work_width: width,
            work_height: height,
        }
    }

    #[test]
    fn monitor_for_rect_centre_span_and_nearest_rules() {
        let monitors = vec![
            monitor("left", -1920, 0, 1920, 1080),
            monitor("main", 0, 0, 2560, 1440),
        ];
        // Centre inside the negative-origin monitor.
        assert_eq!(
            super::monitor_for_rect(rect(-1800, 100, -1000, 500), &monitors),
            Some(0)
        );
        // Centre inside the primary.
        assert_eq!(
            super::monitor_for_rect(rect(100, 100, 900, 500), &monitors),
            Some(1)
        );
        // Centre outside every monitor, overlapping only one: the
        // overlap winner (L-shaped pair touching at a corner).
        let corner = vec![
            monitor("a", 0, 0, 1000, 1000),
            monitor("b", 1000, 1000, 1000, 1000),
        ];
        assert_eq!(
            super::monitor_for_rect(rect(900, 100, 1100, 300), &corner),
            Some(0)
        );
        // No overlap anywhere: nearest by centre distance.
        assert_eq!(
            super::monitor_for_rect(rect(5000, 5000, 5100, 5100), &corner),
            Some(1)
        );
        assert_eq!(
            super::monitor_for_rect(rect(-500, -500, -400, -400), &monitors),
            Some(0)
        );
        // Empty list is None, never a panic.
        assert_eq!(super::monitor_for_rect(rect(0, 0, 10, 10), &[]), None);
    }

    #[test]
    fn minimized_rect_shifts_by_work_minus_monitor_origin() {
        let monitor = rect(0, 0, 1920, 1080);
        let work = rect(0, 48, 1920, 1080);
        let normal = rect(100, 100, 500, 400);
        assert_eq!(
            super::minimized_rect_for_detection(normal, 0, monitor, work),
            rect(100, 148, 500, 448)
        );
        // Tool windows keep workspace coordinates verbatim.
        assert_eq!(
            super::minimized_rect_for_detection(normal, 0x80, monitor, work),
            normal
        );
        // A negative-origin monitor shifts the same way.
        let left_monitor = rect(-1920, 0, 0, 1080);
        let left_work = rect(-1920, 0, 0, 1040);
        assert_eq!(
            super::minimized_rect_for_detection(
                rect(-1800, 100, -1000, 500),
                0,
                left_monitor,
                left_work
            ),
            rect(-1800, 100, -1000, 500)
        );
    }

    /// The pure saved-state decisions: a second enter keeps the original
    /// windowed state (refreshing only the fullscreen rect), and an exit
    /// restores only a state gathered windowed.
    #[test]
    fn fullscreen_saved_state_enter_and_exit_rules() {
        use super::SavedFullscreenState;
        let original = SavedFullscreenState {
            pid: 42,
            style: 0x16CF_0000,
            ex_style: 0x0000_0100,
            was_fullscreen: false,
            fullscreen_rect: rect(0, 0, 1920, 1080),
        };
        let gathered_again = SavedFullscreenState {
            pid: 42,
            style: 0,
            ex_style: 0,
            was_fullscreen: false,
            fullscreen_rect: rect(-1920, 0, 0, 1080),
        };
        // Second enter: original styles survive, rect refreshes.
        let kept = super::fullscreen_state_on_enter(Some(original), gathered_again);
        assert_eq!(kept.style, original.style);
        assert_eq!(kept.ex_style, original.ex_style);
        assert_eq!(kept.fullscreen_rect, rect(-1920, 0, 0, 1080));
        // An entry gathered while fullscreen is replaced by the fresh
        // (windowed) gather.
        let fullscreen_saved = SavedFullscreenState {
            was_fullscreen: true,
            ..original
        };
        let fresh = SavedFullscreenState {
            style: 0x16CF_0000,
            ..gathered_again
        };
        assert_eq!(
            super::fullscreen_state_on_enter(Some(fullscreen_saved), fresh),
            fresh
        );
        // A different pid (recycled handle) never keeps the entry.
        let other_pid = SavedFullscreenState {
            pid: 7,
            ..gathered_again
        };
        assert_eq!(
            super::fullscreen_state_on_enter(Some(original), other_pid),
            other_pid
        );
        // No entry: the gather stands.
        assert_eq!(
            super::fullscreen_state_on_enter(None, gathered_again),
            gathered_again
        );
        // Exit decisions.
        assert!(super::fullscreen_exit_restores_saved(Some(original)));
        assert!(!super::fullscreen_exit_restores_saved(Some(
            fullscreen_saved
        )));
        assert!(!super::fullscreen_exit_restores_saved(None));
    }

    /// The saved-table value projects exactly the five decision fields;
    /// placement halves never reach the enter/exit rules.
    #[test]
    fn saved_window_state_projects_the_fullscreen_facts() {
        use super::{SavedWindowState, WindowRect};

        let state = SavedWindowState {
            pid: 42,
            style: 0x16CF_0000,
            ex_style: 0x0000_0100,
            flags: 7,
            show_cmd: 1,
            min_position: (1, 2),
            max_position: (3, 4),
            normal_position: WindowRect {
                left: 10,
                top: 20,
                right: 110,
                bottom: 220,
            },
            fullscreen_rect: rect(0, 0, 1920, 1080),
            was_fullscreen: true,
        };
        let view = state.fullscreen_view();
        assert_eq!(view.pid, state.pid);
        assert_eq!(view.style, state.style);
        assert_eq!(view.ex_style, state.ex_style);
        assert_eq!(view.was_fullscreen, state.was_fullscreen);
        assert_eq!(view.fullscreen_rect, rect(0, 0, 1920, 1080));
        // Flipping only a placement half leaves the decision input alone.
        let moved = SavedWindowState {
            flags: 0,
            show_cmd: 0,
            min_position: (0, 0),
            max_position: (0, 0),
            normal_position: rect(1, 2, 3, 4),
            ..state
        };
        assert_eq!(moved.fullscreen_view(), view);
    }
}
