//! Pointer, keyboard and scroll input messages.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;

/// Modifier keys held during a keyboard or pointer event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputModifiers {
    /// Shift is held.
    pub shift: bool,
    /// Control is held.
    pub control: bool,
    /// Alt or Option is held.
    pub alt: bool,
    /// Meta or Command is held.
    pub meta: bool,
}

/// Pressed or released state of a key or mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputState {
    /// The key or button went down.
    Pressed,
    /// The key or button went up.
    Released,
}

/// Mouse buttons the protocol can inject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    /// Primary button.
    Left,
    /// Secondary button.
    Right,
    /// Middle button.
    Middle,
    /// Extra back button.
    Back,
    /// Extra forward button.
    Forward,
}

/// Absolute pointer movement in surface pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerMove {
    /// Horizontal position in surface pixels.
    pub x: i32,
    /// Vertical position in surface pixels.
    pub y: i32,
}

/// Mouse button press or release at a surface position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerButton {
    /// Horizontal position in surface pixels.
    pub x: i32,
    /// Vertical position in surface pixels.
    pub y: i32,
    /// Button that changed state.
    pub button: MouseButton,
    /// Whether the button was pressed or released.
    pub state: InputState,
    /// Modifier keys held during the event.
    #[serde(default)]
    pub modifiers: InputModifiers,
}

/// Keyboard press or release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    /// Platform-neutral key code (USB HID usage identifier).
    pub key_code: u32,
    /// Whether the key was pressed or released.
    pub state: InputState,
    /// Modifier keys held during the event.
    #[serde(default)]
    pub modifiers: InputModifiers,
}

/// Scroll wheel delta in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollEvent {
    /// Horizontal delta; positive scrolls right.
    pub delta_x: i32,
    /// Vertical delta; positive scrolls down.
    pub delta_y: i32,
}

/// Input contract messages, tagged by `op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum InputMessage {
    /// Absolute pointer movement.
    PointerMove(PointerMove),
    /// Mouse button press or release.
    PointerButton(PointerButton),
    /// Keyboard press or release.
    Key(KeyEvent),
    /// Scroll wheel delta.
    Scroll(ScrollEvent),
    /// Releases every key and button held by the session.
    ReleaseAll,
}

impl InputMessage {
    /// Validates the nested message payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        Ok(())
    }
}
