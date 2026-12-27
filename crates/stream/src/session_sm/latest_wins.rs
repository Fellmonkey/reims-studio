//! Single-slot latest-wins mailbox.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Single-slot lock-free-ish mailbox: `publish` overwrites an unread value
/// and `take` removes the freshest one.
///
/// Memory is bounded by one value; there are no queues. Cloning the handle
/// shares the same slot and revision counter. Used for `StreamUiSnapshot`
/// delivery to the UI thread and for last-writer-wins desired view/pause
/// wishes; never for input or control commands.
pub struct LatestWins<T> {
    slot: Arc<Mutex<Option<T>>>,
    revision: Arc<AtomicU64>,
}

impl<T> LatestWins<T> {
    /// Creates an empty mailbox with revision `0`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slot: Arc::new(Mutex::new(None)),
            revision: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Stores `value`, returning the unread value it displaced (if any).
    ///
    /// Increments the revision counter on every publish.
    pub fn publish(&self, value: T) -> Option<T> {
        let mut slot = lock_slot(&self.slot);
        let displaced = slot.replace(value);
        drop(slot);
        self.revision.fetch_add(1, Ordering::SeqCst);
        displaced
    }

    /// Takes the freshest unpublished value, leaving the slot empty.
    pub fn take(&self) -> Option<T> {
        lock_slot(&self.slot).take()
    }

    /// Returns `true` when the slot holds an unread value.
    #[must_use]
    pub fn is_filled(&self) -> bool {
        lock_slot(&self.slot).is_some()
    }

    /// Number of publishes so far.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }
}

impl<T: Clone> LatestWins<T> {
    /// Clones the current value without consuming it.
    #[must_use]
    pub fn latest(&self) -> Option<T> {
        lock_slot(&self.slot).clone()
    }
}

impl<T> Clone for LatestWins<T> {
    fn clone(&self) -> Self {
        Self {
            slot: Arc::clone(&self.slot),
            revision: Arc::clone(&self.revision),
        }
    }
}

impl<T> Default for LatestWins<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> fmt::Debug for LatestWins<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let filled = lock_slot(&self.slot).is_some();
        formatter
            .debug_struct("LatestWins")
            .field("filled", &filled)
            .field("revision", &self.revision())
            .finish()
    }
}

fn lock_slot<T>(slot: &Mutex<Option<T>>) -> std::sync::MutexGuard<'_, Option<T>> {
    // A poisoned slot still holds valid data; recover it instead of
    // panicking (no unwrap/expect outside tests).
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}
