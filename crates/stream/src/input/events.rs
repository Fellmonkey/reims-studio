//! Platform-neutral pointer and host-key input event types.

use crate::types::SurfaceId;

/// Mouse button forwarded to the guest tablet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerButton {
    /// Primary (left) button.
    Left,
    /// Secondary (right) button.
    Right,
    /// Auxiliary (middle) button.
    Middle,
}

impl PointerButton {
    /// QMP `btn` button name (`"left"`, `"right"`, `"middle"`).
    #[must_use]
    pub const fn qmp_name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
            Self::Middle => 2,
        }
    }
}

/// Pointer button transition kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerButtonEvent {
    /// Button pressed.
    Down,
    /// Button released.
    Up,
}

/// Host key, neutral to the operating system.
///
/// The platform backend translates VK codes, keysyms or evdev codes into
/// this enum. Latin letters, digits and punctuation are physical US-layout
/// positions; everything else is named after its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HostKey {
    /// `A`.
    A,
    /// `B`.
    B,
    /// `C`.
    C,
    /// `D`.
    D,
    /// `E`.
    E,
    /// `F`.
    F,
    /// `G`.
    G,
    /// `H`.
    H,
    /// `I`.
    I,
    /// `J`.
    J,
    /// `K`.
    K,
    /// `L`.
    L,
    /// `M`.
    M,
    /// `N`.
    N,
    /// `O`.
    O,
    /// `P`.
    P,
    /// `Q`.
    Q,
    /// `R`.
    R,
    /// `S`.
    S,
    /// `T`.
    T,
    /// `U`.
    U,
    /// `V`.
    V,
    /// `W`.
    W,
    /// `X`.
    X,
    /// `Y`.
    Y,
    /// `Z`.
    Z,
    /// Digit `0`.
    Digit0,
    /// Digit `1`.
    Digit1,
    /// Digit `2`.
    Digit2,
    /// Digit `3`.
    Digit3,
    /// Digit `4`.
    Digit4,
    /// Digit `5`.
    Digit5,
    /// Digit `6`.
    Digit6,
    /// Digit `7`.
    Digit7,
    /// Digit `8`.
    Digit8,
    /// Digit `9`.
    Digit9,
    /// `-` / `_`.
    Minus,
    /// `=` / `+`.
    Equal,
    /// `[` / `{`.
    BracketLeft,
    /// `]` / `}`.
    BracketRight,
    /// `\` / `|`.
    Backslash,
    /// `;` / `:`.
    Semicolon,
    /// `'` / `"`.
    Quote,
    /// `` ` `` / `~`.
    Backquote,
    /// `,` / `<`.
    Comma,
    /// `.` / `>`.
    Period,
    /// `/` / `?`.
    Slash,
    /// ISO 102nd key (IntlBackslash).
    IntlBackslash,
    /// Function key `F1`.
    F1,
    /// Function key `F2`.
    F2,
    /// Function key `F3`.
    F3,
    /// Function key `F4`.
    F4,
    /// Function key `F5`.
    F5,
    /// Function key `F6`.
    F6,
    /// Function key `F7`.
    F7,
    /// Function key `F8`.
    F8,
    /// Function key `F9`.
    F9,
    /// Function key `F10`.
    F10,
    /// Function key `F11`.
    F11,
    /// Function key `F12`.
    F12,
    /// Function key `F13`.
    F13,
    /// Function key `F14`.
    F14,
    /// Function key `F15`.
    F15,
    /// Function key `F16`.
    F16,
    /// Function key `F17`.
    F17,
    /// Function key `F18`.
    F18,
    /// Function key `F19`.
    F19,
    /// Function key `F20`.
    F20,
    /// Escape.
    Escape,
    /// Tab.
    Tab,
    /// Caps Lock.
    CapsLock,
    /// Backspace.
    Backspace,
    /// Return / Enter.
    Enter,
    /// Space.
    Space,
    /// Insert.
    Insert,
    /// Forward Delete.
    Delete,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Up arrow.
    ArrowUp,
    /// Down arrow.
    ArrowDown,
    /// Left arrow.
    ArrowLeft,
    /// Right arrow.
    ArrowRight,
    /// Left Shift.
    ShiftLeft,
    /// Right Shift.
    ShiftRight,
    /// Left Control.
    ControlLeft,
    /// Right Control.
    ControlRight,
    /// Left Alt / Option.
    AltLeft,
    /// Right Alt / Option.
    AltRight,
    /// Left Meta / Super / Command.
    MetaLeft,
    /// Right Meta / Super / Command.
    MetaRight,
    /// Print Screen.
    PrintScreen,
    /// Scroll Lock.
    ScrollLock,
    /// Pause / Break.
    Pause,
    /// Num Lock.
    NumLock,
    /// Keypad `0`.
    Numpad0,
    /// Keypad `1`.
    Numpad1,
    /// Keypad `2`.
    Numpad2,
    /// Keypad `3`.
    Numpad3,
    /// Keypad `4`.
    Numpad4,
    /// Keypad `5`.
    Numpad5,
    /// Keypad `6`.
    Numpad6,
    /// Keypad `7`.
    Numpad7,
    /// Keypad `8`.
    Numpad8,
    /// Keypad `9`.
    Numpad9,
    /// Keypad `+`.
    NumpadAdd,
    /// Keypad `-`.
    NumpadSubtract,
    /// Keypad `*`.
    NumpadMultiply,
    /// Keypad `/`.
    NumpadDivide,
    /// Keypad decimal separator.
    NumpadDecimal,
    /// Keypad Enter.
    NumpadEnter,
}

/// Event sent by the Surface Host Thread to the stream engine.
#[derive(Debug, Clone, PartialEq)]
pub enum HostInputEvent {
    /// Pointer moved over a surface.
    ///
    /// Coordinates are content-surface pixels from its top-left corner and
    /// may lie outside `[0, surface_w] x [0, surface_h]` while the pointer is
    /// captured during a drag. `surface_w` and `surface_h` are the content
    /// size in host pixels, used for normalization.
    PointerMove {
        /// Surface receiving the move.
        surface: SurfaceId,
        /// Horizontal content coordinate in host pixels.
        x: f64,
        /// Vertical content coordinate in host pixels.
        y: f64,
        /// Content width in host pixels.
        surface_w: u32,
        /// Content height in host pixels.
        surface_h: u32,
    },
    /// Pointer moved to an absolute guest display point.
    ///
    /// Coordinates are guest display points, independent of the host surface
    /// placement and client pixels. Synthetic drags and zoom clicks use this
    /// variant so a host placement that lags behind the guest geometry cannot
    /// shift the target.
    PointerMoveGuest {
        /// Surface receiving the move.
        surface: SurfaceId,
        /// Horizontal guest display coordinate in guest points.
        x: f64,
        /// Vertical guest display coordinate in guest points.
        y: f64,
    },
    /// Pointer button transition on a surface.
    PointerButton {
        /// Surface receiving the transition.
        surface: SurfaceId,
        /// Button whose state changed.
        button: PointerButton,
        /// `true` for press, `false` for release.
        down: bool,
    },
    /// Wheel scroll in whole notches.
    ///
    /// `dy > 0` scrolls up (wheel-up), `dx > 0` scrolls right (wheel-right).
    /// Delta accumulation from trackpads is the backend's responsibility.
    Wheel {
        /// Surface receiving the scroll.
        surface: SurfaceId,
        /// Horizontal notches; positive is right.
        dx: i32,
        /// Vertical notches; positive is up.
        dy: i32,
    },
    /// Key transition on a surface.
    Key {
        /// Surface receiving the key.
        surface: SurfaceId,
        /// Host key.
        key: HostKey,
        /// `true` for press, `false` for release.
        down: bool,
        /// `true` when the OS generated an auto-repeat.
        repeat: bool,
        /// Printable character produced by the key, when known.
        text: Option<char>,
    },
    /// Surface gained focus; the engine decides guest raise/activation.
    Focus {
        /// Focused surface.
        surface: SurfaceId,
    },
    /// Surface lost focus.
    Blur {
        /// Blurred surface.
        surface: SurfaceId,
    },
    /// Pointer left the surface without capture.
    Leave {
        /// Surface the pointer left.
        surface: SurfaceId,
    },
}
