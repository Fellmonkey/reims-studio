//! Bounded recent-result cache for job idempotency.
//!
//! The executor remembers the last 64 finished results for 10 minutes and
//! replays the saved result body on a redelivered job id instead of
//! executing the job again. The cache serializes to a tiny JSON document
//! so a process restart keeps the memory.

use serde::{Deserialize, Serialize};

/// Maximum remembered results.
pub const RESULT_CACHE_CAPACITY: usize = 64;
/// Maximum age of a remembered result in milliseconds (10 minutes).
pub const RESULT_CACHE_TTL_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    id: String,
    body: String,
    saved_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEntry {
    id: String,
    body: String,
    saved_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCache {
    v: u32,
    entries: Vec<WireEntry>,
}

/// Recent job result bodies keyed by job id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentResultCache {
    entries: Vec<Entry>,
    capacity: usize,
    ttl_ms: u64,
}

impl Default for RecentResultCache {
    fn default() -> Self {
        Self::new()
    }
}

impl RecentResultCache {
    /// Creates a cache with the protocol defaults (64 entries, 10 min).
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(RESULT_CACHE_CAPACITY, RESULT_CACHE_TTL_MS)
    }

    /// Creates a cache with explicit bounds.
    #[must_use]
    pub fn with_limits(capacity: usize, ttl_ms: u64) -> Self {
        Self {
            entries: Vec::new(),
            capacity,
            ttl_ms,
        }
    }

    /// Number of currently retained entries (pruning happens on access).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no entries are retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn prune(&mut self, now_ms: u64) {
        let ttl = self.ttl_ms;
        self.entries
            .retain(|entry| now_ms.saturating_sub(entry.saved_ms) <= ttl);
        if self.entries.len() > self.capacity {
            let drop_count = self.entries.len() - self.capacity;
            self.entries.drain(0..drop_count);
        }
    }

    /// Looks up a saved result body for `id`, pruning expired entries.
    #[must_use]
    pub fn get(&mut self, id: &str, now_ms: u64) -> Option<String> {
        self.prune(now_ms);
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.body.clone())
    }

    /// Saves or refreshes the result body for `id`.
    pub fn insert(&mut self, id: impl Into<String>, body: impl Into<String>, now_ms: u64) {
        let id = id.into();
        self.prune(now_ms);
        self.entries.retain(|entry| entry.id != id);
        self.entries.push(Entry {
            id,
            body: body.into(),
            saved_ms: now_ms,
        });
        if self.entries.len() > self.capacity {
            let drop_count = self.entries.len() - self.capacity;
            self.entries.drain(0..drop_count);
        }
    }

    /// Serializes the retained entries to JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        let wire = WireCache {
            v: 1,
            entries: self
                .entries
                .iter()
                .map(|entry| WireEntry {
                    id: entry.id.clone(),
                    body: entry.body.clone(),
                    saved_ms: entry.saved_ms,
                })
                .collect(),
        };
        serde_json::to_string(&wire).unwrap_or_default()
    }

    /// Parses a persisted cache; a corrupt document yields an empty cache
    /// with the default limits.
    #[must_use]
    pub fn load_json(text: &str) -> Self {
        let Ok(wire) = serde_json::from_str::<WireCache>(text) else {
            return Self::new();
        };
        if wire.v != 1 {
            return Self::new();
        }
        let mut cache = Self::new();
        for entry in wire.entries {
            if !entry.id.is_empty() && entry.id.len() <= 128 && entry.body.len() <= 4 * 1024 * 1024
            {
                cache.entries.retain(|existing| existing.id != entry.id);
                cache.entries.push(Entry {
                    id: entry.id,
                    body: entry.body,
                    saved_ms: entry.saved_ms,
                });
            }
        }
        if cache.entries.len() > cache.capacity {
            let drop_count = cache.entries.len() - cache.capacity;
            cache.entries.drain(0..drop_count);
        }
        cache
    }
}
