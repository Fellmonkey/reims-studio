//! Keyboard and pointer translation from X11 events into `HostInputEvent`s.
//!
//! The Surface Host Thread owns the keyboard mapping table and a short
//! auto-repeat bridge: X11 servers report auto-repeat as a release/press pair
//! with the same timestamp and keycode, which is folded back into one repeat
//! press so the stream engine sees ordinary key transitions.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use reims_stream::input::HostInputEvent;
use reims_stream::types::SurfaceId;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{ConnectionExt as _, KeyButMask, Keycode};
use x11rb::rust_connection::RustConnection;

use super::PresentEvent;
use super::pure::{
    PointerButtonAction, host_key_for, keycode_keysym, keysym_text, pointer_button_action,
};

/// How long a pending key release waits for a same-timestamp repeat press.
const REPEAT_WINDOW: Duration = Duration::from_millis(30);

struct PendingRelease {
    keycode: u8,
    time: u32,
    surface: SurfaceId,
    key: reims_stream::input::HostKey,
    at: Instant,
}

/// Key event fields extracted from an X11 key event.
pub(super) struct KeyInput {
    pub keycode: u8,
    pub time: u32,
    pub shift: bool,
    pub caps: bool,
    pub mode_switch: bool,
}

/// Keyboard mapping table and auto-repeat state for the surface host thread.
pub(super) struct KeyboardState {
    keysyms: Vec<u32>,
    per_keycode: usize,
    min_keycode: u8,
    pending: Option<PendingRelease>,
}

impl KeyboardState {
    /// Reads the server keyboard mapping table. Returns `None` when the
    /// mapping request fails or the keycode range is empty.
    pub(super) fn new(conn: &RustConnection) -> Option<Self> {
        let setup = conn.setup();
        let min_keycode = setup.min_keycode;
        let max_keycode = setup.max_keycode;
        if max_keycode < min_keycode {
            return None;
        }
        let count = if max_keycode == min_keycode {
            1
        } else {
            max_keycode - min_keycode + 1
        };
        let reply = conn
            .get_keyboard_mapping(min_keycode, count)
            .ok()?
            .reply()
            .ok()?;
        let per_keycode = usize::from(reply.keysyms_per_keycode);
        if per_keycode == 0 {
            return None;
        }
        Some(Self {
            keysyms: reply.keysyms,
            per_keycode,
            min_keycode,
            pending: None,
        })
    }

    /// Processes one key press or release and emits the matching input event.
    pub(super) fn handle_key(
        &mut self,
        events: &Sender<PresentEvent>,
        surface: SurfaceId,
        input: &KeyInput,
        down: bool,
        now: Instant,
    ) {
        let sym = keycode_keysym(
            &self.keysyms,
            self.per_keycode,
            self.min_keycode,
            input.keycode,
            input.shift,
            input.caps,
            input.mode_switch,
        );
        let key = host_key_for(input.keycode, sym);
        let Some(key) = key else {
            self.flush_pending(events);
            return;
        };
        if down {
            let repeat = match &self.pending {
                Some(pending) if pending.keycode == input.keycode && pending.time == input.time => {
                    self.pending = None;
                    true
                }
                Some(_) => {
                    self.emit_pending(events);
                    false
                }
                None => false,
            };
            let _ = events.send(PresentEvent::Input(HostInputEvent::Key {
                surface,
                key,
                down: true,
                repeat,
                text: keysym_text(sym),
            }));
        } else {
            self.flush_pending(events);
            self.pending = Some(PendingRelease {
                keycode: input.keycode,
                time: input.time,
                surface,
                key,
                at: now,
            });
        }
    }

    /// Emits a pending release once the auto-repeat window has elapsed.
    pub(super) fn flush_due(&mut self, events: &Sender<PresentEvent>, now: Instant) {
        if let Some(pending) = &self.pending
            && now.duration_since(pending.at) >= REPEAT_WINDOW
        {
            self.emit_pending(events);
        }
    }

    /// Emits any pending key release immediately (blur, focus loss, shutdown).
    pub(super) fn flush_pending(&mut self, events: &Sender<PresentEvent>) {
        self.emit_pending(events);
    }

    fn emit_pending(&mut self, events: &Sender<PresentEvent>) {
        if let Some(pending) = self.pending.take() {
            let _ = events.send(PresentEvent::Input(HostInputEvent::Key {
                surface: pending.surface,
                key: pending.key,
                down: false,
                repeat: false,
                text: None,
            }));
        }
    }
}

/// Decodes the modifier flags of an X11 key event.
pub(super) fn key_input(keycode: Keycode, time: u32, state: KeyButMask) -> KeyInput {
    KeyInput {
        keycode,
        time,
        shift: state.contains(KeyButMask::SHIFT),
        caps: state.contains(KeyButMask::LOCK),
        mode_switch: state.contains(KeyButMask::MOD5),
    }
}

/// Emits a pointer-move event with window-local coordinates.
pub(super) fn send_pointer_move(
    events: &Sender<PresentEvent>,
    surface: SurfaceId,
    x: i16,
    y: i16,
    client_w: u32,
    client_h: u32,
) {
    let _ = events.send(PresentEvent::Input(HostInputEvent::PointerMove {
        surface,
        x: f64::from(x),
        y: f64::from(y),
        surface_w: client_w,
        surface_h: client_h,
    }));
}

/// Emits the position and button or wheel event for an X11 button event.
pub(super) fn send_pointer_button(
    events: &Sender<PresentEvent>,
    surface: SurfaceId,
    button: u8,
    press: bool,
    x: i16,
    y: i16,
    client: (u32, u32),
) {
    send_pointer_move(events, surface, x, y, client.0, client.1);
    match pointer_button_action(button, press) {
        PointerButtonAction::Button { button, down } => {
            let _ = events.send(PresentEvent::Input(HostInputEvent::PointerButton {
                surface,
                button,
                down,
            }));
        }
        PointerButtonAction::Wheel { dx, dy } => {
            let _ = events.send(PresentEvent::Input(HostInputEvent::Wheel {
                surface,
                dx,
                dy,
            }));
        }
        PointerButtonAction::Ignore => {}
    }
}
