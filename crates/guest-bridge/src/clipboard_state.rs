//! The clipboard slot: the current payload, its monotonic id, its origin
//! and the bookkeeping the longpoll and the handlers share. Split out of
//! `lib.rs` for the workspace source-files line cap; re-exported from the
//! crate root so every existing path reads unchanged.

use std::sync::Arc;

use reims_core::contracts::ClipboardPolicy;

use crate::clipboard_meta::{ClipboardFileMeta, ClipboardMeta};
use crate::{ClipboardKind, ClipboardMethod};

/// Who wrote a clipboard slot payload, for the causal arbitration of
/// competing posts (see [`ClipboardState::admit_post`]) and the policy
/// direction gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ClipOrigin {
    /// No origin header: an older sender or the bridge itself. Such posts
    /// are always accepted (backward compatibility).
    #[default]
    Legacy,
    /// The launcher (`X-Reims-Origin: host`; the older launcher-only
    /// `X-Reims-Clip-Origin` header still classifies as host).
    Host,
    /// The guest agent (`X-Reims-Origin: guest`).
    Guest,
}

impl ClipOrigin {
    /// Parses the origin headers of one request. The explicit
    /// `X-Reims-Origin` decides; the older `X-Reims-Clip-Origin` still
    /// reads as host; absence is legacy.
    pub(crate) fn from_headers(request_header: &str) -> Self {
        match crate::http::header_value(request_header, "x-reims-origin").map(str::trim) {
            Some("host") => Self::Host,
            Some("guest") => Self::Guest,
            _ if crate::http::header_value(request_header, "x-reims-clip-origin").is_some() => {
                Self::Host
            }
            _ => Self::Legacy,
        }
    }

    /// Whether this origin writes host-side content (the policy
    /// direction gate keeps its old meaning: header present = host).
    pub(crate) fn is_host(self) -> bool {
        self == Self::Host
    }
}

/// The causal predecessor a post declares (`X-Reims-Seen-Id`): the newest
/// payload id its sender had already consumed when it made this one.
/// `None` when the header is absent or unparseable - a legacy post with no
/// causal claim, which arbitration always accepts.
pub(crate) fn parse_seen_id(request_header: &str) -> Option<u64> {
    crate::http::header_value(request_header, "x-reims-seen-id")
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// The current typed clipboard payload. File entries are
/// `(safe basename, bytes)` pairs, already validated against the caps.
/// The byte and text fields sit behind `Arc` so a reader can clone the
/// payload out of the clipboard lock in O(1) and serialize it outside
/// the critical section: the payload bytes are shared, never copied
/// under the lock.
#[derive(Debug, Clone)]
pub(crate) enum ClipboardPayload {
    /// Plain text, mirrored to the legacy `/clipboard` endpoint.
    Text {
        /// Monotonic payload id (0 only for the never-changed initial value).
        id: u64,
        /// The text itself.
        text: Arc<str>,
        /// How the payload arrived, when the poster named one.
        method: Option<ClipboardMethod>,
    },
    /// One or more files copied as files.
    Files {
        /// Monotonic payload id.
        id: u64,
        /// `(safe basename, decoded bytes)` pairs, at most the posting
        /// policy's files cap in total (the default is
        /// [`MAX_CLIPBOARD_FILES_BYTES`]).
        entries: Vec<(String, Arc<[u8]>)>,
        /// How the payload arrived, when the poster named one.
        method: Option<ClipboardMethod>,
    },
    /// A PNG image.
    Image {
        /// Monotonic payload id.
        id: u64,
        /// PNG bytes (signature already checked), at most the posting
        /// policy's image cap (the default is
        /// [`MAX_CLIPBOARD_IMAGE_BYTES`]).
        png: Arc<[u8]>,
        /// How the payload arrived, when the poster named one.
        method: Option<ClipboardMethod>,
    },
}

impl ClipboardPayload {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Text { id, .. } | Self::Files { id, .. } | Self::Image { id, .. } => *id,
        }
    }

    /// How this payload arrived, when the poster named one (`None`
    /// for payloads posted by peers that predate the method field).
    pub(crate) fn method(&self) -> Option<ClipboardMethod> {
        match self {
            Self::Text { method, .. } | Self::Files { method, .. } | Self::Image { method, .. } => {
                *method
            }
        }
    }

    /// True only for the never-changed initial slot: empty text with
    /// id 0. The invariant making `id == 0` mean "never set" is that
    /// [`ClipboardState::default`] starts `next_id` at 1 and every
    /// `set_*` assigns through `assign_id`, and
    /// even a revoke assigns a fresh id — so id 0 can never reappear
    /// once anything has been posted, and a deliberately posted empty
    /// text carries id ≥ 1 and is NOT this slot. Longpoll treats the
    /// initial slot as "unchanged" for every `since` (see
    /// `handle_clipboard_meta_like`), never as a payload to deliver.
    pub(crate) fn is_initial_empty(&self) -> bool {
        matches!(self, Self::Text { id: 0, text, .. } if text.is_empty())
    }

    pub(crate) fn kind(&self) -> ClipboardKind {
        match self {
            Self::Text { .. } => ClipboardKind::Text,
            Self::Files { .. } => ClipboardKind::Files,
            Self::Image { .. } => ClipboardKind::Image,
        }
    }

    /// The wire metadata for this payload (`GET /clipboard.json`).
    pub(crate) fn meta(&self) -> ClipboardMeta {
        match self {
            Self::Text { id, text, method } => ClipboardMeta {
                kind: self.kind(),
                id: *id,
                text: Some(text.to_string()),
                files: Vec::new(),
                size: None,
                mime: None,
                method: *method,
            },
            Self::Files {
                id,
                entries,
                method,
            } => ClipboardMeta {
                kind: self.kind(),
                id: *id,
                text: None,
                files: entries
                    .iter()
                    .map(|(name, bytes)| ClipboardFileMeta {
                        name: name.clone(),
                        size: bytes.len() as u64,
                    })
                    .collect(),
                size: None,
                mime: None,
                method: *method,
            },
            Self::Image { id, png, method } => ClipboardMeta {
                kind: self.kind(),
                id: *id,
                text: None,
                files: Vec::new(),
                size: Some(png.len() as u64),
                mime: Some(String::from("image/png")),
                method: *method,
            },
        }
    }
}

/// Clipboard payload plus its bookkeeping: the next monotonic id to assign
/// (starting at 1, so the first change made through any endpoint gets id 1)
/// and the last id the guest reported as applied via `/clipboard/ack`.
#[derive(Debug)]
pub(crate) struct ClipboardState {
    payload: ClipboardPayload,
    next_id: u64,
    last_acked_id: u64,
    /// Origin of the current payload (arbitration): a cross-origin post
    /// that predates this payload is refused. `Legacy` accepts everything.
    origin: ClipOrigin,
    /// Current payload id, broadcast on every `set_*` (and every revoke)
    /// while the state lock is held, so longpoll waiters wake under the
    /// same critical section that changed the payload.
    changed: tokio::sync::watch::Sender<u64>,
}

impl Default for ClipboardState {
    fn default() -> Self {
        let (changed, _initial) = tokio::sync::watch::channel(0);
        Self {
            payload: ClipboardPayload::Text {
                id: 0,
                text: Arc::from(""),
                method: None,
            },
            next_id: 1,
            last_acked_id: 0,
            origin: ClipOrigin::Legacy,
            changed,
        }
    }
}

impl ClipboardState {
    fn assign_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    pub(crate) fn payload(&self) -> &ClipboardPayload {
        &self.payload
    }

    /// Causal arbitration for one incoming write: a post from one origin
    /// must not supersede a newer payload from the other. Legacy posts
    /// (no origin/seen headers, or the bridge itself) are always accepted,
    /// and so are same-origin posts - a sender retrying its own copy is
    /// never stale against itself. `seen` is the newest payload id the
    /// sender had consumed; an absent claim is legacy and accepted.
    pub(crate) fn admit_post(&self, origin: ClipOrigin, seen: Option<u64>) -> bool {
        let cross_origin = matches!(
            (self.origin, origin),
            (ClipOrigin::Host, ClipOrigin::Guest) | (ClipOrigin::Guest, ClipOrigin::Host)
        );
        !cross_origin || seen.is_none_or(|seen| seen >= self.payload.id())
    }

    pub(crate) fn last_acked_id(&self) -> u64 {
        self.last_acked_id
    }

    pub(crate) fn set_last_acked_id(&mut self, id: u64) {
        self.last_acked_id = id;
    }

    /// A receiver on the payload-id watch, for longpoll waits. Subscribe
    /// before checking the current id so no change slips between the
    /// check and the wait.
    pub(crate) fn subscribe_changed(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Revoke-analog: when the current payload's kind is switched off in
    /// `policy` entirely (its sync toggle is false), replace the slot
    /// with empty text under a fresh id. A kind allowed in at least one
    /// direction is left alone — reads are not direction-gated, and the
    /// payload may legitimately be in flight toward the allowed side.
    pub(crate) fn revoke_if_forbidden(&mut self, policy: &ClipboardPolicy) {
        let forbidden = match self.payload {
            ClipboardPayload::Text { .. } => !policy.sync_text,
            ClipboardPayload::Files { .. } => !policy.sync_files,
            ClipboardPayload::Image { .. } => !policy.sync_images,
        };
        if forbidden {
            let id = self.assign_id();
            self.payload = ClipboardPayload::Text {
                id,
                text: Arc::from(""),
                method: None,
            };
            // The bridge itself wrote this placeholder: neither side's
            // post is stale against it.
            self.origin = ClipOrigin::Legacy;
            let _ = self.changed.send(id);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_text(&mut self, text: String) -> u64 {
        self.set_text_with_method(text, None, ClipOrigin::Legacy)
    }

    /// [`Self::set_text`] keeping the poster's transfer method for
    /// the meta the guest overlay renders, and the poster's origin for
    /// the slot arbitration.
    pub(crate) fn set_text_with_method(
        &mut self,
        text: impl Into<Arc<str>>,
        method: Option<ClipboardMethod>,
        origin: ClipOrigin,
    ) -> u64 {
        let id = self.assign_id();
        self.payload = ClipboardPayload::Text {
            id,
            text: text.into(),
            method,
        };
        self.origin = origin;
        let _ = self.changed.send(id);
        id
    }

    /// Sets a files payload under a fresh monotonic id. The id is
    /// always server-assigned (including for `/clipboard/from-files`
    /// guest uploads, whose caller-chosen id line is accepted for wire
    /// compatibility but ignored): guest-chosen ids lived in the same
    /// space as the monotonic counter, so a collision made the host
    /// mistake a fresh payload for an already-applied echo.
    /// Sets a files payload keeping the poster's transfer method.
    pub(crate) fn set_files_with_method(
        &mut self,
        entries: Vec<(String, Arc<[u8]>)>,
        method: Option<ClipboardMethod>,
        origin: ClipOrigin,
    ) -> u64 {
        let id = self.assign_id();
        self.payload = ClipboardPayload::Files {
            id,
            entries,
            method,
        };
        self.origin = origin;
        let _ = self.changed.send(id);
        id
    }

    pub(crate) fn set_image(&mut self, png: impl Into<Arc<[u8]>>, origin: ClipOrigin) -> u64 {
        self.set_image_with_method(png, None, origin)
    }

    /// [`Self::set_image`] keeping the poster's transfer method.
    pub(crate) fn set_image_with_method(
        &mut self,
        png: impl Into<Arc<[u8]>>,
        method: Option<ClipboardMethod>,
        origin: ClipOrigin,
    ) -> u64 {
        let id = self.assign_id();
        self.payload = ClipboardPayload::Image {
            id,
            png: png.into(),
            method,
        };
        self.origin = origin;
        let _ = self.changed.send(id);
        id
    }
}
