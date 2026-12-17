//! Layout tokens shared by the shell, the screens and the toast surface.
//!
//! These are the spacing and size numbers the UI already used inline. Keeping
//! them here does not change the layout: every constant holds the exact value
//! that was previously written at the call site. Typography stays in
//! [`crate::ui::theme`], which owns the shadcn text scale.

/// Padding of the whole page and of the wizard sidebar.
pub const PAGE_PADDING: f32 = 16.0;

/// Gap inside one composite widget (toast title and description).
pub const GAP_2XS: f32 = 4.0;

/// Gap between tightly related rows, such as two list entries.
pub const GAP_XS: f32 = 6.0;

/// Gap between controls of one action bar.
pub const GAP_SM: f32 = 8.0;

/// Gap between form fields inside a card.
pub const GAP_MD: f32 = 10.0;

/// Gap between cards and page sections.
pub const GAP_LG: f32 = 12.0;

/// Gap between the navigation rail and the content column.
pub const GAP_XL: f32 = 16.0;

/// Width of the post-setup labelled navigation rail.
pub const RAIL_W: f32 = 176.0;

/// Width of the wizard's step sidebar.
pub const SIDEBAR_W: f32 = 220.0;

/// Width of the label column in a form row.
pub const LABEL_W: f32 = 120.0;

/// Height of the scrollable changelog preview.
pub const LOG_VIEW_H: f32 = 120.0;

/// Gutter reserved on the scrollbar side of a scroll area so the overlay
/// scrollbar never draws over cards, trays or text at the viewport edge.
pub const SCROLL_GUTTER: f32 = 14.0;

/// Maximum width of the toast stack.
pub const TOAST_MAX_W: f32 = 384.0;

/// Width of the floating update card and GitHub-star popup; it shrinks with
/// the window instead of overflowing a narrow viewport.
pub const FLOATING_CARD_W: f32 = 320.0;

/// Padding inside the floating update card and GitHub-star popup.
pub const FLOATING_CARD_PADDING: f32 = 16.0;

/// Extra rail width in RTL locales: Arabic page labels ("الجهاز الظاهري")
/// are wider than the LTR ones and would clip at the tray edge.
pub const RAIL_RTL_EXTRA_W: f32 = 28.0;

/// Right inset inside RTL rows and trays that absorbs the script renderer's
/// Arabic draw-vs-measure overshoot before it crosses the right border.
pub const RTL_ROW_INSET: f32 = 16.0;

/// Expanded toasts shown at once; older ones are peeking behind them.
pub const TOAST_VISIBLE: usize = 3;

/// Gap between expanded toasts (`[--gap:0.75rem]` in the upstream CSS).
pub const TOAST_GAP: f32 = 12.0;

/// Padding inside one toast.
pub const TOAST_PADDING: f32 = 17.0;

/// Distance between the toast stack and the window edges.
pub const TOAST_EDGE_PADDING: f32 = 24.0;
