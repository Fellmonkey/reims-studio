//! Poison-recovering lock helpers: the one spelling of "lock it and take the
//! value back from a poisoned lock".
//!
//! A panic while a thread holds a [`Mutex`] or [`RwLock`] guard poisons the
//! lock: every later `lock`/`read`/`write` returns a [`PoisonError`] instead
//! of the guard. The locks in this workspace guard plain data (desired-state
//! cells, channel slots, saved-state tables) whose invariants a panicking
//! holder cannot break beyond reuse, so recovering the inner value is the
//! honest answer everywhere the lock is shared. These helpers are that
//! recovery, written once instead of per module.
//!
//! # Quick start
//!
//! ```
//! use std::sync::Mutex;
//!
//! use reims_core::sync::lock_unpoisoned;
//!
//! let state = Mutex::new(2 + 2);
//! *lock_unpoisoned(&state) += 1;
//! assert_eq!(*lock_unpoisoned(&state), 5);
//! ```
//!
//! [`PoisonError`]: std::sync::PoisonError

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Locks `mutex`, recovering the guard from a poisoned lock.
///
/// A poisoned lock means a previous holder panicked; the guarded value is
/// returned as it was left instead of propagating that panic to every later
/// user. This is the shared spelling of
/// `.unwrap_or_else(|poisoned| poisoned.into_inner())`.
///
/// # Panics
///
/// Panics only where [`Mutex::lock`] does: when the current thread already
/// holds the lock. Poisoning itself never panics here.
pub fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Takes a read guard of `lock`, recovering it from a poisoned lock.
///
/// See [`lock_unpoisoned`] for why recovery is the shared policy.
///
/// # Panics
///
/// Panics only where [`RwLock::read`] does: when the current thread already
/// holds the write lock. Poisoning itself never panics here.
pub fn lock_read_unpoisoned<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Takes a write guard of `lock`, recovering it from a poisoned lock.
///
/// See [`lock_unpoisoned`] for why recovery is the shared policy.
///
/// # Panics
///
/// Panics only where [`RwLock::write`] does: when the current thread already
/// holds the lock. Poisoning itself never panics here.
pub fn lock_write_unpoisoned<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, RwLock};

    use super::{lock_read_unpoisoned, lock_unpoisoned, lock_write_unpoisoned};

    #[test]
    fn healthy_locks_return_their_guard() {
        let mutex = Mutex::new(7u32);
        *lock_unpoisoned(&mutex) += 1;
        assert_eq!(*lock_unpoisoned(&mutex), 8);

        let lock = RwLock::new(String::from("a"));
        assert_eq!(&*lock_read_unpoisoned(&lock), "a");
        lock_write_unpoisoned(&lock).push('b');
        assert_eq!(&*lock_read_unpoisoned(&lock), "ab");
    }

    #[test]
    fn poisoned_mutex_is_recovered_with_its_value() {
        let mutex = Arc::new(Mutex::new(1u32));
        let holder = Arc::clone(&mutex);
        let outcome = std::thread::spawn(move || {
            let mut guard = holder.lock().expect("first lock");
            *guard = 2;
            panic!("poison the mutex");
        })
        .join();
        assert!(outcome.is_err(), "the holder thread must have panicked");
        assert!(mutex.is_poisoned());
        assert!(mutex.lock().is_err(), "a plain lock reports the poison");
        assert_eq!(*lock_unpoisoned(&mutex), 2);
        *lock_unpoisoned(&mutex) = 3;
        assert_eq!(*lock_unpoisoned(&mutex), 3);
    }

    #[test]
    fn poisoned_rwlock_is_recovered_for_reads_and_writes() {
        let lock = Arc::new(RwLock::new(String::from("seed")));
        let holder = Arc::clone(&lock);
        let outcome = std::thread::spawn(move || {
            let mut guard = holder.write().expect("first write");
            guard.push_str("-held");
            panic!("poison the rwlock");
        })
        .join();
        assert!(outcome.is_err(), "the holder thread must have panicked");
        assert!(lock.is_poisoned());
        assert_eq!(&*lock_read_unpoisoned(&lock), "seed-held");
        lock_write_unpoisoned(&lock).push_str("-after");
        assert_eq!(&*lock_read_unpoisoned(&lock), "seed-held-after");
    }
}
