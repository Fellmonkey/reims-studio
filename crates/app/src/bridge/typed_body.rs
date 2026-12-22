//! Streaming JSON request body for typed clipboard posts: the envelope
//! and each file's base64 are produced chunk by chunk straight from the
//! capture, so a full-cap transfer never holds the capture plus a
//! base64 `serde_json::Value` plus its serialized text at once (the old
//! path peaked around 0.8 GiB). Exact wire length is computed without
//! materializing the body, so the request can declare `Content-Length`
//! (the bridge parses only length-framed bodies).
//!
//! Split out of `clipboard_sync.rs` for the workspace source-files line
//! cap; re-exported there so the post path and its tests read unchanged.

use super::clipboard_sync::HostTypedCapture;

/// Base64 length (standard alphabet, padded) of `bytes`, matching
/// `reims_guest_bridge::base64_encode`.
fn base64_wire_len(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4
}

/// File bytes encoded per streaming step: a multiple of three, so every
/// chunk but a file's last encodes without padding and the concatenated
/// chunks equal the whole file's encoding.
pub(crate) const BASE64_CHUNK_BYTES: usize = 48 * 1024;

/// A JSON string literal for `value` (quoted and escaped exactly as the
/// serde_json materialization spells it).
fn json_string(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

const FILES_PREFIX: &str = "{\"kind\":\"files\",\"files\":[";
const FILE_PREFIX: &str = "{\"data_base64\":\"";
const FILE_MIDDLE: &str = "\",\"name\":";
const FILES_SUFFIX_HEAD: &str = "],\"method\":\"";
const IMAGE_PREFIX: &str = "{\"kind\":\"image\",\"method\":\"";
const IMAGE_MIDDLE: &str = "\",\"png_base64\":\"";
/// Closing `"}` of the envelope (the method or the last base64 string).
const ENVELOPE_CLOSE: &str = "\"}";

/// Exact wire length of [`TypedPayloadBody`]'s output, computed without
/// materializing it. `None` when there is nothing to post.
pub(crate) fn typed_payload_len(
    capture: &HostTypedCapture,
    method: reims_guest_bridge::ClipboardMethod,
) -> Option<usize> {
    let method = method.as_str();
    match capture {
        HostTypedCapture::Files { entries, .. } => {
            let mut len = FILES_PREFIX.len();
            for (index, (name, bytes)) in entries.iter().enumerate() {
                if index > 0 {
                    len += 1;
                }
                len += FILE_PREFIX.len()
                    + base64_wire_len(bytes.len())
                    + FILE_MIDDLE.len()
                    + json_string(name).len()
                    + 1;
            }
            Some(len + FILES_SUFFIX_HEAD.len() + method.len() + ENVELOPE_CLOSE.len())
        }
        HostTypedCapture::Image { png, .. } => Some(
            IMAGE_PREFIX.len()
                + method.len()
                + IMAGE_MIDDLE.len()
                + base64_wire_len(png.len())
                + ENVELOPE_CLOSE.len(),
        ),
        HostTypedCapture::Unchanged(_) => None,
    }
}

/// Streaming JSON request body for one typed clipboard post.
pub(crate) struct TypedPayloadBody<'a> {
    capture: &'a HostTypedCapture,
    method: &'a str,
    pending: Vec<u8>,
    /// Bytes of `pending` already handed to the caller.
    pending_at: usize,
    state: BodyState,
}

/// Where [`TypedPayloadBody`] is in the envelope.
enum BodyState {
    /// Envelope prefix not written yet.
    Prefix,
    /// Writing file `index`'s bytes from `offset`.
    FileData { index: usize, offset: usize },
    /// Envelope suffix not written yet.
    Suffix,
    /// Everything was written.
    Done,
}

impl<'a> TypedPayloadBody<'a> {
    pub(crate) fn new(
        capture: &'a HostTypedCapture,
        method: reims_guest_bridge::ClipboardMethod,
    ) -> Self {
        Self {
            capture,
            method: method.as_str(),
            pending: Vec::new(),
            pending_at: 0,
            state: BodyState::Prefix,
        }
    }

    /// Fills `pending` with the next piece of the body, advancing the state.
    fn fill(&mut self) {
        match &mut self.state {
            BodyState::Prefix => {
                match self.capture {
                    HostTypedCapture::Files { .. } => {
                        self.pending.extend_from_slice(FILES_PREFIX.as_bytes())
                    }
                    HostTypedCapture::Image { .. } => {
                        self.pending.extend_from_slice(IMAGE_PREFIX.as_bytes());
                        self.pending.extend_from_slice(self.method.as_bytes());
                        self.pending.extend_from_slice(IMAGE_MIDDLE.as_bytes());
                    }
                    HostTypedCapture::Unchanged(_) => {}
                }
                self.state = BodyState::FileData {
                    index: 0,
                    offset: 0,
                };
            }
            BodyState::FileData { index, offset } => {
                let (name, bytes) = match self.capture {
                    HostTypedCapture::Files { entries, .. } => {
                        let Some((name, bytes)) = entries.get(*index) else {
                            self.state = BodyState::Suffix;
                            return;
                        };
                        (name.as_str(), bytes.as_slice())
                    }
                    HostTypedCapture::Image { png, .. } => ("", png.as_slice()),
                    HostTypedCapture::Unchanged(_) => {
                        self.state = BodyState::Done;
                        return;
                    }
                };
                if *offset == 0 && matches!(self.capture, HostTypedCapture::Files { .. }) {
                    if *index > 0 {
                        self.pending.push(b',');
                    }
                    // The object opens before its first byte, so an empty
                    // file still carries the empty base64 field.
                    self.pending.extend_from_slice(FILE_PREFIX.as_bytes());
                }
                let remaining = bytes.len().saturating_sub(*offset);
                if remaining == 0 {
                    // This file's bytes are done: close its object (files)
                    // or the envelope (image), then move on.
                    match self.capture {
                        HostTypedCapture::Files { .. } => {
                            self.pending.extend_from_slice(FILE_MIDDLE.as_bytes());
                            self.pending.extend_from_slice(json_string(name).as_bytes());
                            self.pending.push(b'}');
                            *index += 1;
                            *offset = 0;
                        }
                        HostTypedCapture::Image { .. } => self.state = BodyState::Suffix,
                        HostTypedCapture::Unchanged(_) => self.state = BodyState::Done,
                    }
                    return;
                }
                let take = remaining.min(BASE64_CHUNK_BYTES);
                let chunk = &bytes[*offset..*offset + take];
                self.pending
                    .extend_from_slice(reims_guest_bridge::base64_encode(chunk).as_bytes());
                *offset += take;
            }
            BodyState::Suffix => {
                match self.capture {
                    HostTypedCapture::Files { .. } => {
                        self.pending.extend_from_slice(FILES_SUFFIX_HEAD.as_bytes());
                        self.pending.extend_from_slice(self.method.as_bytes());
                    }
                    HostTypedCapture::Image { .. } => {}
                    HostTypedCapture::Unchanged(_) => {}
                }
                self.pending.extend_from_slice(ENVELOPE_CLOSE.as_bytes());
                self.state = BodyState::Done;
            }
            BodyState::Done => {}
        }
    }
}

impl std::io::Read for TypedPayloadBody<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pending_at == self.pending.len() && !matches!(self.state, BodyState::Done) {
            self.pending.clear();
            self.pending_at = 0;
            self.fill();
        }
        let available = &self.pending[self.pending_at..];
        let take = out.len().min(available.len());
        out[..take].copy_from_slice(&available[..take]);
        self.pending_at += take;
        Ok(take)
    }
}
