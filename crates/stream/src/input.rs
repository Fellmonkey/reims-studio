//! Input events, QMP input batching and tablet coordinate mapping.
//!
//! The batcher spaces and coalesces input so that USB HID reports are not
//! collapsed or lost. QEMU synchronizes HID state once per `input-send-event`
//! command, so every key, button and wheel transition is emitted as its own
//! batch, spaced by a small per-device cadence:
//!
//! - keyboard batches: 2 ms, or 3 ms for extended qcodes that occupy two HID
//!   queue slots (`ctrl_r`, `alt_r`, `meta_l`, `meta_r`, `insert`, `delete`,
//!   `home`, `end`, `pgup`, `pgdn`, `left`, `right`, `up`, `down`,
//!   `kp_divide`);
//! - mouse buttons: 3 ms between batches (press and release never share a
//!   batch);
//! - wheel notches: one notch per batch, 4 ms apart;
//! - keyboard and pointer due markers are independent; wheel batches wait
//!   for a pending keyboard due (Shift + wheel ordering) and keyboard
//!   batches after a wheel wait for the wheel due;
//! - pointer moves coalesce and ride in front of the next batch (or are
//!   sent alone), and never appear twice in one batch.
//!
//! The Unicode fallback ([`GuestInputEvent::Text`]) uses a separate queue and
//! is always emitted as a text-only batch.

use std::collections::{BTreeSet, VecDeque};

use serde_json::{Value, json};

use crate::types::Size;

/// Maximum number of raw non-text events buffered by an [`InputBatcher`].
pub const INPUT_QUEUE_CAP: usize = 512;

/// Maximum number of events in one [`InputBatch`] by default.
pub const MAX_BATCH_EVENTS: usize = 16;

/// Maximum number of Unicode fallback characters queued by default.
pub const MAX_TEXT_CHARS: usize = 256;

mod events;

pub use events::{HostInputEvent, HostKey, PointerButton, PointerButtonEvent};

/// Guest-level input event accepted by [`InputBatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestInputEvent {
    /// Guest key transition by QEMU qcode.
    Key {
        /// QEMU qcode name, e.g. `"a"` or `"meta_l"`.
        qcode: String,
        /// `true` for press, `false` for release.
        down: bool,
    },
    /// Guest mouse button transition.
    Button {
        /// Button whose state changed.
        button: PointerButton,
        /// `true` for press, `false` for release.
        down: bool,
    },
    /// Absolute tablet position in device units (`0..=32767`).
    MoveAbs {
        /// Horizontal device units.
        x: u16,
        /// Vertical device units.
        y: u16,
    },
    /// One wheel notch.
    ///
    /// `up` and `down` select the vertical direction; when neither is set,
    /// `right == true` encodes wheel-right and `right == false` encodes
    /// wheel-left. If several flags are set, the priority is up, down,
    /// right, left.
    Wheel {
        /// Wheel-up notch.
        up: bool,
        /// Wheel-right notch (wheel-left when neither `up` nor `down` is set).
        right: bool,
        /// Wheel-down notch.
        down: bool,
    },
    /// Unicode text fallback, delivered through the bridge `/input/type`
    /// endpoint instead of QMP.
    Text {
        /// Text to type.
        text: String,
    },
}

/// A ready-to-send batch of guest input events.
///
/// Batches containing [`GuestInputEvent::Text`] never mix with QMP events.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputBatch {
    /// Ordered events of this batch.
    pub events: Vec<GuestInputEvent>,
}

impl InputBatch {
    /// Builds the QMP `input-send-event` command for non-text events.
    ///
    /// Returns `None` when the batch has no QMP events (empty or text-only).
    /// [`GuestInputEvent::MoveAbs`] expands into two `abs` events (`x`, then
    /// `y`); a wheel notch becomes one `btn` event with `down: true`.
    #[must_use]
    pub fn to_qmp_command(&self) -> Option<Value> {
        let mut events = Vec::new();
        for event in &self.events {
            match event {
                GuestInputEvent::Key { qcode, down } => events.push(json!({
                    "type": "key",
                    "data": {
                        "down": down,
                        "key": { "type": "qcode", "data": qcode },
                    },
                })),
                GuestInputEvent::Button { button, down } => events.push(json!({
                    "type": "btn",
                    "data": { "down": down, "button": button.qmp_name() },
                })),
                GuestInputEvent::MoveAbs { x, y } => {
                    events.push(json!({
                        "type": "abs",
                        "data": { "axis": "x", "value": x },
                    }));
                    events.push(json!({
                        "type": "abs",
                        "data": { "axis": "y", "value": y },
                    }));
                }
                GuestInputEvent::Wheel { up, right, down } => {
                    events.push(json!({
                        "type": "btn",
                        "data": { "down": true, "button": wheel_button_name(*up, *right, *down) },
                    }));
                }
                GuestInputEvent::Text { .. } => {}
            }
        }
        if events.is_empty() {
            return None;
        }
        Some(json!({
            "execute": "input-send-event",
            "arguments": { "events": events },
        }))
    }

    /// Concatenates all [`GuestInputEvent::Text`] payloads in the batch.
    ///
    /// Returns `None` when the batch contains no text events.
    #[must_use]
    pub fn text(&self) -> Option<String> {
        let mut out = String::new();
        let mut found = false;
        for event in &self.events {
            if let GuestInputEvent::Text { text } = event {
                found = true;
                out.push_str(text);
            }
        }
        found.then_some(out)
    }
}

fn wheel_button_name(up: bool, right: bool, down: bool) -> &'static str {
    if up {
        "wheel-up"
    } else if down {
        "wheel-down"
    } else if right {
        "wheel-right"
    } else {
        "wheel-left"
    }
}

/// Limits of an [`InputBatcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputLimits {
    /// Maximum number of queued raw non-text events (default 512).
    pub queue_cap: usize,
    /// Maximum queued Unicode fallback characters (default 256).
    pub max_text_chars: usize,
    /// Maximum events per batch (default 16; values below 1 behave as 1).
    pub max_events_per_batch: usize,
}

impl Default for InputLimits {
    fn default() -> Self {
        Self {
            queue_cap: INPUT_QUEUE_CAP,
            max_text_chars: MAX_TEXT_CHARS,
            max_events_per_batch: MAX_BATCH_EVENTS,
        }
    }
}

/// Snapshot of the inputs currently held down.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldInputs {
    /// Held guest qcodes in sorted order.
    pub keys: BTreeSet<String>,
    /// Held buttons as `[left, right, middle]`.
    pub buttons: [bool; 3],
}

/// Queued input events to guest batcher.
///
/// Holds at most `queue_cap` raw non-text events plus a separate text queue
/// of at most `max_text_chars` characters. The held state reflects the guest
/// state after every queued event is applied.
#[derive(Debug, Clone)]
pub struct InputBatcher {
    limits: InputLimits,
    queue: VecDeque<GuestInputEvent>,
    text: String,
    held_keys: BTreeSet<String>,
    held_buttons: [bool; 3],
    keyboard_due_ms: u64,
    pointer_due_ms: u64,
    wheel_due_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchClass {
    Key { extended: bool },
    Button,
    Wheel,
    Immediate,
}

impl BatchClass {
    fn of(event: &GuestInputEvent) -> Self {
        match event {
            GuestInputEvent::Key { qcode, .. } => Self::Key {
                extended: is_extended_qcode(qcode),
            },
            GuestInputEvent::Button { .. } => Self::Button,
            GuestInputEvent::Wheel { .. } => Self::Wheel,
            GuestInputEvent::MoveAbs { .. } | GuestInputEvent::Text { .. } => Self::Immediate,
        }
    }

    const fn gap_ms(self) -> u64 {
        match self {
            Self::Key { extended: true } => 3,
            Self::Key { extended: false } => 2,
            Self::Button => 3,
            Self::Wheel => 4,
            Self::Immediate => 0,
        }
    }
}

impl InputBatcher {
    /// Creates an empty batcher with the given limits.
    #[must_use]
    pub fn new(limits: InputLimits) -> Self {
        Self {
            limits,
            queue: VecDeque::new(),
            text: String::new(),
            held_keys: BTreeSet::new(),
            held_buttons: [false; 3],
            keyboard_due_ms: 0,
            pointer_due_ms: 0,
            wheel_due_ms: 0,
        }
    }

    /// Queues one guest-level event.
    ///
    /// `now_ms` is accepted for API symmetry; cadence is applied when batches
    /// are drained. Returns `true` when the event was queued or coalesced and
    /// `false` when it was dropped:
    ///
    /// - a `Key`/`Button` press for an already held input is an idempotent
    ///   repeat and is ignored; a release for an input that is not held is
    ///   ignored;
    /// - `MoveAbs` coalesces with an immediately preceding queued move;
    /// - at capacity, moves replace the oldest queued move, presses are
    ///   dropped (the caller logs the `false`), and releases always succeed
    ///   by evicting a move, wheel notch, queued press or non-final queued
    ///   release; a release is never dropped;
    /// - `Text` is truncated to the remaining text capacity and returns
    ///   `false` when any character was dropped (or the text was empty).
    pub fn push(&mut self, event: GuestInputEvent, now_ms: u64) -> bool {
        let _ = now_ms;
        match event {
            GuestInputEvent::Text { text } => self.push_text(&text),
            event @ GuestInputEvent::MoveAbs { .. } => self.push_move(event),
            GuestInputEvent::Key { qcode, down } => {
                if down {
                    if self.held_keys.contains(&qcode) || self.queue.len() >= self.limits.queue_cap
                    {
                        return false;
                    }
                    self.held_keys.insert(qcode.clone());
                    self.queue.push_back(GuestInputEvent::Key { qcode, down });
                    true
                } else {
                    if !self.held_keys.contains(&qcode) {
                        return false;
                    }
                    self.make_room_for_release();
                    self.held_keys.remove(&qcode);
                    self.queue.push_back(GuestInputEvent::Key { qcode, down });
                    true
                }
            }
            GuestInputEvent::Button { button, down } => {
                let index = button.index();
                if down {
                    if self.held_buttons[index] || self.queue.len() >= self.limits.queue_cap {
                        return false;
                    }
                    self.held_buttons[index] = true;
                    self.queue
                        .push_back(GuestInputEvent::Button { button, down });
                    true
                } else {
                    if !self.held_buttons[index] {
                        return false;
                    }
                    self.make_room_for_release();
                    self.held_buttons[index] = false;
                    self.queue
                        .push_back(GuestInputEvent::Button { button, down });
                    true
                }
            }
            GuestInputEvent::Wheel { up, right, down } => {
                if self.queue.len() >= self.limits.queue_cap {
                    return false;
                }
                self.queue
                    .push_back(GuestInputEvent::Wheel { up, right, down });
                true
            }
        }
    }

    /// Drains every batch ready to be sent at `now_ms`, in order.
    ///
    /// Batches are marked as delivered at `now_ms`, which advances the
    /// keyboard, pointer and wheel due markers. Ready text is returned as one
    /// trailing text-only batch.
    #[must_use]
    pub fn drain_due(&mut self, now_ms: u64) -> Vec<InputBatch> {
        let mut batches = Vec::new();
        while let Some((consume, class)) = self.front_batch() {
            if self.wait_ms(class, now_ms) > 0 {
                break;
            }
            let mut events = Vec::with_capacity(consume);
            for _ in 0..consume {
                if let Some(event) = self.queue.pop_front() {
                    events.push(event);
                }
            }
            self.mark_delivered(class, now_ms);
            batches.push(InputBatch { events });
        }
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            batches.push(InputBatch {
                events: vec![GuestInputEvent::Text { text }],
            });
        }
        batches
    }

    /// Earliest time at which [`Self::drain_due`] can return the next batch.
    ///
    /// Returns `None` when nothing is queued. A pending text batch is ready
    /// immediately and yields `Some(0)`.
    #[must_use]
    pub fn next_due_ms(&self) -> Option<u64> {
        if !self.text.is_empty() {
            return Some(0);
        }
        let (_, class) = self.front_batch()?;
        Some(self.due_ms(class))
    }

    /// Snapshot of the currently held inputs.
    #[must_use]
    pub fn held(&self) -> HeldInputs {
        HeldInputs {
            keys: self.held_keys.clone(),
            buttons: self.held_buttons,
        }
    }

    /// Queues synthetic releases for every held key and button at the front
    /// of the queue and returns the batches ready at `now_ms`.
    ///
    /// Queued events for the released keys and buttons are discarded first so
    /// a stale press cannot arrive after its synthetic release. Button
    /// releases are queued first (`left`, `right`, `middle`), then key
    /// releases in sorted qcode order. Releases are never dropped, even when
    /// the queue is at capacity. The caller keeps calling [`Self::drain_due`]
    /// to flush the remaining release batches as their cadence expires.
    pub fn release_all(&mut self, now_ms: u64) -> Vec<InputBatch> {
        let keys: Vec<String> = self.held_keys.iter().cloned().collect();
        let buttons: Vec<PointerButton> = [
            PointerButton::Left,
            PointerButton::Right,
            PointerButton::Middle,
        ]
        .into_iter()
        .filter(|button| self.held_buttons[button.index()])
        .collect();
        let released_buttons = self.held_buttons;
        self.held_keys.clear();
        self.held_buttons = [false; 3];
        if !keys.is_empty() || !buttons.is_empty() {
            let released_keys: BTreeSet<String> = keys.iter().cloned().collect();
            self.queue.retain(|event| match event {
                GuestInputEvent::Key { qcode, .. } => !released_keys.contains(qcode),
                GuestInputEvent::Button { button, .. } => !released_buttons[button.index()],
                GuestInputEvent::MoveAbs { .. }
                | GuestInputEvent::Wheel { .. }
                | GuestInputEvent::Text { .. } => true,
            });
            let mut releases = Vec::with_capacity(keys.len() + buttons.len());
            for button in buttons {
                releases.push(GuestInputEvent::Button {
                    button,
                    down: false,
                });
            }
            for qcode in &keys {
                releases.push(GuestInputEvent::Key {
                    qcode: qcode.clone(),
                    down: false,
                });
            }
            while self.queue.len().saturating_add(releases.len()) > self.limits.queue_cap {
                let Some(index) = self.evictable_index() else {
                    break;
                };
                self.queue.remove(index);
            }
            for event in releases.into_iter().rev() {
                self.queue.push_front(event);
            }
        }
        self.drain_due(now_ms)
    }

    /// Returns `true` when no non-text event and no text is queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty() && self.text.is_empty()
    }

    fn push_text(&mut self, text: &str) -> bool {
        let current = self.text.chars().count();
        let available = self.limits.max_text_chars.saturating_sub(current);
        let total = text.chars().count();
        if available == 0 || total == 0 {
            return false;
        }
        for ch in text.chars().take(available) {
            self.text.push(ch);
        }
        total <= available
    }

    fn push_move(&mut self, event: GuestInputEvent) -> bool {
        if let Some(back) = self.queue.back_mut()
            && matches!(back, GuestInputEvent::MoveAbs { .. })
        {
            *back = event;
            return true;
        }
        if self.queue.len() < self.limits.queue_cap {
            self.queue.push_back(event);
            return true;
        }
        if let Some(index) = self
            .queue
            .iter()
            .position(|queued| matches!(queued, GuestInputEvent::MoveAbs { .. }))
        {
            self.queue.remove(index);
            self.queue.push_back(event);
            return true;
        }
        false
    }

    fn make_room_for_release(&mut self) {
        while self.queue.len() >= self.limits.queue_cap {
            let Some(index) = self.evictable_index() else {
                break;
            };
            self.queue.remove(index);
        }
    }

    /// Chooses an event that can be dropped without leaving a stuck key:
    /// moves, then wheel notches, then queued presses (the guest simply never
    /// sees the press), then releases that are not the final queued event for
    /// their input (a later transition fixes the state anyway).
    fn evictable_index(&self) -> Option<usize> {
        if let Some(index) = self
            .queue
            .iter()
            .position(|queued| matches!(queued, GuestInputEvent::MoveAbs { .. }))
        {
            return Some(index);
        }
        if let Some(index) = self
            .queue
            .iter()
            .position(|queued| matches!(queued, GuestInputEvent::Wheel { .. }))
        {
            return Some(index);
        }
        if let Some(index) = self.queue.iter().position(|queued| {
            matches!(
                queued,
                GuestInputEvent::Key { down: true, .. }
                    | GuestInputEvent::Button { down: true, .. }
            )
        }) {
            return Some(index);
        }
        for (index, queued) in self.queue.iter().enumerate() {
            match queued {
                GuestInputEvent::Key { qcode, down: false } => {
                    let is_last = !self.queue.iter().skip(index + 1).any(|later| {
                        matches!(later, GuestInputEvent::Key { qcode: later_qcode, .. } if later_qcode == qcode)
                    });
                    if !is_last {
                        return Some(index);
                    }
                }
                GuestInputEvent::Button {
                    button,
                    down: false,
                } => {
                    let is_last = !self.queue.iter().skip(index + 1).any(|later| {
                        matches!(later, GuestInputEvent::Button { button: later_button, .. } if later_button == button)
                    });
                    if !is_last {
                        return Some(index);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn front_batch(&self) -> Option<(usize, BatchClass)> {
        let first = self.queue.front()?;
        if matches!(first, GuestInputEvent::MoveAbs { .. }) {
            if self.limits.max_events_per_batch >= 2
                && self.queue.len() >= 2
                && let Some(second) = self.queue.get(1)
                && !matches!(second, GuestInputEvent::MoveAbs { .. })
            {
                return Some((2, BatchClass::of(second)));
            }
            return Some((1, BatchClass::Immediate));
        }
        Some((1, BatchClass::of(first)))
    }

    fn due_ms(&self, class: BatchClass) -> u64 {
        match class {
            BatchClass::Immediate => 0,
            BatchClass::Key { .. } => self.keyboard_due_ms.max(self.wheel_due_ms),
            BatchClass::Wheel => self.pointer_due_ms.max(self.keyboard_due_ms),
            BatchClass::Button => self.pointer_due_ms,
        }
    }

    fn wait_ms(&self, class: BatchClass, now_ms: u64) -> u64 {
        if class.gap_ms() == 0 {
            0
        } else {
            self.due_ms(class).saturating_sub(now_ms)
        }
    }

    fn mark_delivered(&mut self, class: BatchClass, now_ms: u64) {
        let gap = class.gap_ms();
        if gap == 0 {
            return;
        }
        let due = now_ms.saturating_add(gap);
        match class {
            BatchClass::Key { .. } => self.keyboard_due_ms = due,
            BatchClass::Button => self.pointer_due_ms = due,
            BatchClass::Wheel => {
                self.pointer_due_ms = due;
                self.wheel_due_ms = due;
            }
            BatchClass::Immediate => {}
        }
    }
}

fn is_extended_qcode(qcode: &str) -> bool {
    matches!(
        qcode,
        "ctrl_r"
            | "alt_r"
            | "meta_l"
            | "meta_r"
            | "insert"
            | "delete"
            | "home"
            | "end"
            | "pgup"
            | "pgdn"
            | "left"
            | "right"
            | "up"
            | "down"
            | "kp_divide"
    )
}

/// Surface geometry in guest display points (`origin + size`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfacePoints {
    /// Left edge in guest display points (may be negative).
    pub origin_x: i32,
    /// Top edge in guest display points (may be negative).
    pub origin_y: i32,
    /// Surface width in guest display points.
    pub w: u32,
    /// Surface height in guest display points.
    pub h: u32,
}

/// Stateless mapper from host surface pixels to guest tablet device units.
///
/// The formula matches the existing drag-in mapping: local surface pixels are
/// converted to guest display points, divided by the full display size,
/// clamped to `0.0..=1.0` and rounded to `0..=32767`. Host DPI scaling and
/// guest HiDPI cancel out because the surface size is given in its own
/// pixels; letterboxed content is handled by the caller passing coordinates
/// relative to the content area together with its pixel size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabletMapper;

impl TabletMapper {
    /// Maps local surface pixels to `(x, y)` device units in `0..=32767`.
    ///
    /// Degenerate sizes (`surface_w == 0`, `surface_h == 0` or a zero display
    /// dimension) map that axis to `0` without panicking. Coordinates outside
    /// the surface or a surface partly outside the display are clamped to the
    /// display edges.
    #[must_use]
    pub fn map_local(
        surface: SurfacePoints,
        local_x: f64,
        local_y: f64,
        surface_w: u32,
        surface_h: u32,
        display_points: Size,
    ) -> (u16, u16) {
        (
            map_axis(
                surface.origin_x,
                surface.w,
                local_x,
                surface_w,
                display_points.w,
            ),
            map_axis(
                surface.origin_y,
                surface.h,
                local_y,
                surface_h,
                display_points.h,
            ),
        )
    }

    /// Maps an absolute guest display point to `(x, y)` device units.
    ///
    /// Coordinates are already in guest display points, so no surface
    /// placement or host pixel size is involved. Values outside the display
    /// and non-finite values are clamped like [`Self::map_local`].
    #[must_use]
    pub fn map_guest(x: f64, y: f64, display_points: Size) -> (u16, u16) {
        let norm_x = if display_points.w == 0 {
            0.0
        } else {
            x / f64::from(display_points.w)
        };
        let norm_y = if display_points.h == 0 {
            0.0
        } else {
            y / f64::from(display_points.h)
        };
        (units_from_norm(norm_x), units_from_norm(norm_y))
    }
}

fn map_axis(origin: i32, points: u32, local: f64, surface_px: u32, display_points: u32) -> u16 {
    if surface_px == 0 || display_points == 0 {
        return 0;
    }
    let guest = f64::from(origin) + (local / f64::from(surface_px)) * f64::from(points);
    let norm = guest / f64::from(display_points);
    units_from_norm(norm)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the normalized coordinate is clamped to 0.0..=1.0 and rounded, so the value fits u16 in 0..=32767"
)]
fn units_from_norm(norm: f64) -> u16 {
    let clamped = if norm.is_nan() {
        0.0
    } else {
        norm.clamp(0.0, 1.0)
    };
    (clamped * 32_767.0).round() as u16
}

#[cfg(test)]
mod tests;
