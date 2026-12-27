//! Host input translation: keymap, tablet mapping and QMP batching.

use reims_stream::input::{
    GuestInputEvent, HostInputEvent, InputBatch, InputBatcher, InputLimits, SurfacePoints,
    TabletMapper,
};
use reims_stream::keymap::{KeymapState, ModifierContext, ModifierMap, SmartModifierConfig};
use reims_stream::layout::{Layout, SurfacePlacement};
use reims_stream::types::SurfaceId;

use super::types::KeymapConfig;

/// Largest number of wheel notches queued from one host wheel event.
const MAX_WHEEL_NOTCHES: u32 = 16;
/// Upper bound of synthetic drain iterations when flushing held releases.
const MAX_FLUSH_ITERATIONS: usize = 512;

/// Translates host input events into guest input batches and drains them on
/// the batcher cadence.
pub(super) struct InputRouter {
    keymap: KeymapState,
    batcher: InputBatcher,
    base: ModifierMap,
    smart: SmartModifierConfig,
    context: ModifierContext,
}

impl InputRouter {
    /// Creates a router with the configured modifier policy.
    pub(super) fn new(config: KeymapConfig) -> Self {
        Self {
            keymap: KeymapState::new(),
            batcher: InputBatcher::new(InputLimits::default()),
            base: config.base,
            smart: config.smart,
            context: ModifierContext::default(),
        }
    }

    /// Updates the focus context used to resolve smart modifiers.
    pub(super) fn set_context(&mut self, mut context: ModifierContext) {
        context.is_terminal = self.smart.is_terminal(&context);
        self.context = context;
    }

    /// Translates one host input event into queued guest events.
    pub(super) fn translate(
        &mut self,
        event: &HostInputEvent,
        layout: Option<&Layout>,
        now_ms: u64,
    ) {
        match event {
            HostInputEvent::PointerMove {
                surface,
                x,
                y,
                surface_w,
                surface_h,
            } => {
                let Some(layout) = layout else {
                    return;
                };
                let Some(placement) = placement_of(layout, *surface) else {
                    return;
                };
                let Ok(w) = u32::try_from(placement.visible_rect.w.max(0)) else {
                    return;
                };
                let Ok(h) = u32::try_from(placement.visible_rect.h.max(0)) else {
                    return;
                };
                let points = SurfacePoints {
                    origin_x: placement.visible_rect.x,
                    origin_y: placement.visible_rect.y,
                    w,
                    h,
                };
                let (tx, ty) = TabletMapper::map_local(
                    points,
                    *x,
                    *y,
                    *surface_w,
                    *surface_h,
                    layout.display_points,
                );
                let _ = self
                    .batcher
                    .push(GuestInputEvent::MoveAbs { x: tx, y: ty }, now_ms);
            }
            HostInputEvent::PointerMoveGuest { x, y, .. } => {
                let Some(layout) = layout else {
                    return;
                };
                let (tx, ty) = TabletMapper::map_guest(*x, *y, layout.display_points);
                let _ = self
                    .batcher
                    .push(GuestInputEvent::MoveAbs { x: tx, y: ty }, now_ms);
            }
            HostInputEvent::PointerButton { button, down, .. } => {
                let _ = self.batcher.push(
                    GuestInputEvent::Button {
                        button: *button,
                        down: *down,
                    },
                    now_ms,
                );
            }
            HostInputEvent::Wheel { dx, dy, .. } => self.push_wheel(*dx, *dy, now_ms),
            HostInputEvent::Key {
                key,
                down,
                repeat,
                text,
                ..
            } => {
                let map = self.smart.config_for(&self.base, &self.context);
                let events = self.keymap.translate(*key, *down, *repeat, *text, &map);
                for event in events {
                    let _ = self.batcher.push(event, now_ms);
                }
            }
            HostInputEvent::Focus { .. }
            | HostInputEvent::Blur { .. }
            | HostInputEvent::Leave { .. } => {}
        }
    }

    fn push_wheel(&mut self, dx: i32, dy: i32, now_ms: u64) {
        let vertical = dy.unsigned_abs().min(MAX_WHEEL_NOTCHES);
        for _ in 0..vertical {
            let _ = self.batcher.push(
                GuestInputEvent::Wheel {
                    up: dy > 0,
                    right: false,
                    down: dy < 0,
                },
                now_ms,
            );
        }
        let horizontal = dx.unsigned_abs().min(MAX_WHEEL_NOTCHES);
        for _ in 0..horizontal {
            let _ = self.batcher.push(
                GuestInputEvent::Wheel {
                    up: false,
                    right: dx > 0,
                    down: false,
                },
                now_ms,
            );
        }
    }

    /// Drains batches whose cadence expired at `now_ms`.
    pub(super) fn drain_due(&mut self, now_ms: u64) -> Vec<InputBatch> {
        self.batcher.drain_due(now_ms)
    }

    /// Earliest time at which the next batch becomes ready.
    pub(super) fn next_due_ms(&self) -> Option<u64> {
        self.batcher.next_due_ms()
    }

    /// Releases every held key and button immediately, clears keymap state
    /// and returns all release batches in order regardless of cadence.
    pub(super) fn flush_all_releases(&mut self, now_ms: u64) -> Vec<InputBatch> {
        let mut batches = self.batcher.release_all(now_ms);
        let mut clock = now_ms;
        for _ in 0..MAX_FLUSH_ITERATIONS {
            if self.batcher.is_empty() {
                break;
            }
            let Some(next) = self.batcher.next_due_ms() else {
                break;
            };
            clock = clock.max(next);
            let more = self.batcher.drain_due(clock);
            if more.is_empty() {
                break;
            }
            batches.extend(more);
        }
        self.keymap.clear();
        batches
    }
}

fn placement_of(layout: &Layout, surface: SurfaceId) -> Option<&SurfacePlacement> {
    layout
        .placements
        .iter()
        .find(|placement| placement.surface == surface)
        .or_else(|| {
            layout
                .mac_desktop
                .as_ref()
                .filter(|placement| placement.surface == surface)
        })
}
